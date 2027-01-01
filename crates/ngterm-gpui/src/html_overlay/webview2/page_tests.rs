//! One page driven through the seam its web view sits behind (`fake_native`): the calls it makes on the web view, what
//! it posts to the core, the prompts it opens and the keyboard, on GPUI's test windows.

use std::io::Write as _;

use gpui_kit::{TestAppContext, VisualTestContext, px, size};
use ngterm_core::html::ReplicaContent;
use ngterm_proto::RemotePeer;
use tempfile::{NamedTempFile, TempDir};

use super::super::fake_native::{self, Call, FakeEngine, FakeView, Model, Probe, overlay, url_overlay};
use super::*;

const NEXT: &str = "https://example.invalid/next";
const OUTSIDE: &str = "https://outside.invalid/path";

fn colors() -> PanelColors {
    PanelColors::resolve(&TerminalColors::default(), None)
}

struct Driven {
    page: Rc<Page>,
    view: Probe,
    model: Model,
    overlay: HtmlOverlay,
    engine: Rc<FakeEngine>,
}

/// `overlay`'s page with a web view, what it did at that cleared.
fn driven(overlay: &HtmlOverlay) -> Driven {
    let driven = realized(overlay);
    driven.view.take();
    driven
}

/// `overlay`'s page with a web view.
fn realized(overlay: &HtmlOverlay) -> Driven {
    realized_in(overlay, Model::new(overlay))
}

/// `overlay`'s page with a web view, its reports posted to `model`.
fn realized_in(overlay: &HtmlOverlay, model: Model) -> Driven {
    let engine = fake_native::install();
    let page = Page::new(overlay, None, colors(), Storage::Ephemeral, &model.poster());
    let (web_view, view) = FakeView::made();
    page.realized(web_view);
    Driven {
        page,
        view,
        model,
        overlay: overlay.clone(),
        engine,
    }
}

impl Driven {
    fn report(&self, report: Report, cx: &mut TestAppContext) {
        cx.update(|cx| self.page.report(report, cx));
    }

    /// The model's load state and error, once the page's posts landed.
    fn load(&mut self) -> (HtmlLoadState, Option<String>) {
        self.model.drain();
        let overlay = self.model.overlay();
        (overlay.load_state, overlay.load_error.clone())
    }

    /// Takes the page on screen, the model's value as it stands.
    fn show(&self, cx: &mut App) {
        self.page.apply(&self.overlay, true, cx);
    }

    /// The model's next value, reloading `target`.
    fn reloading(&mut self, target: HtmlReloadTarget) -> HtmlOverlay {
        self.overlay.reload_revision += 1;
        self.overlay.reload_target = target;
        self.overlay.clone()
    }
}

fn navigation(uri: &str, main_frame: bool, user: bool, redirect: bool, id: u64) -> Navigation {
    Navigation {
        uri: uri.to_owned(),
        main_frame,
        user,
        reload: false,
        redirect,
        id,
    }
}

fn nonce_of(page: &Page) -> String {
    page.nonce().split_once(':').unwrap().0.to_owned()
}

fn reply_of(call: &Call) -> serde_json::Value {
    let Call::Post(json) = call else {
        panic!("not a reply: {call:?}");
    };
    serde_json::from_str(json).unwrap()
}

/// `overlay`'s model with a page element in a test window of 800x500.
fn mounted<'a>(driven: &Driven, cx: &'a mut TestAppContext) -> (Entity<PageView>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let page = Rc::clone(&driven.page);
    let (element, cx) = cx.add_window_view(move |window, cx| PageView::new(page, 11, window, cx));
    cx.simulate_resize(size(px(800.), px(500.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (element, cx)
}

fn focus_element(element: &Entity<PageView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| element.update(cx, |view, cx| window.focus(view.focus(), cx)));
    cx.run_until_parked();
}

fn file_overlay(html: &str) -> (HtmlOverlay, NamedTempFile) {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(html.as_bytes()).unwrap();
    let source = overlay(HtmlSource::File {
        path: file.path().to_string_lossy().into_owned(),
        grant_root: None,
    });
    (source, file)
}

fn document_overlay() -> HtmlOverlay {
    overlay(HtmlSource::Document {
        path: std::env::temp_dir().join("clicked.html").to_string_lossy().into_owned(),
    })
}

/// Another document's bytes, delivered as the current read's.
fn read_finishes(page: &Page, result: Result<String, String>) {
    let generation = page.document_generation.next();
    page.document_loaded(generation, result.map(Built::Html));
}

// MARK: - making the page

#[test]
fn a_url_page_loads_its_source_once_it_has_a_web_view() {
    let source = url_overlay();
    let engine = fake_native::install();
    let model = Model::new(&source);
    let page = Page::new(&source, None, colors(), Storage::Ephemeral, &model.poster());
    assert_eq!(page.id(), source.id);
    assert_eq!(page.overlay(), source);
    assert_eq!(page.storage(), &Storage::Ephemeral);
    assert!(!page.uses_saved_store());
    assert!(page.active() && !page.on_screen() && page.native().is_none());
    assert_eq!(page.theme(), colors().theme());
    assert!(page.element().is_none() && page.element_window().is_none());
    assert!(page.wants_native());
    page.set_building(true);
    assert!(!page.wants_native(), "a web view on its way is not asked for twice");
    let (web_view, view) = FakeView::made();
    page.realized(web_view);
    assert!(page.native().is_some() && !page.wants_native());
    assert_eq!(view.take(), [Call::Load("https://example.invalid/start".to_owned())]);
    assert!(engine.opened().is_empty());
}

#[test]
fn a_page_on_the_saved_store_says_so_and_one_without_a_store_wants_no_web_view() {
    fake_native::install();
    let saved = Page::new(
        &url_overlay(),
        None,
        colors(),
        Storage::Saved,
        &crate::state::detached_poster(),
    );
    assert!(saved.uses_saved_store());
    let unavailable = Storage::Unavailable("no profile".to_owned());
    let without = Page::new(
        &url_overlay(),
        None,
        colors(),
        unavailable,
        &crate::state::detached_poster(),
    );
    assert!(!without.wants_native());
}

#[test]
fn a_page_without_its_store_fails_with_the_reason_and_loads_nothing() {
    let source = url_overlay();
    fake_native::install();
    let mut model = Model::new(&source);
    let unavailable = Storage::Unavailable("no profile".to_owned());
    let page = Page::new(&source, None, colors(), unavailable, &model.poster());
    let (web_view, view) = FakeView::made();
    page.realized(web_view);
    assert!(view.take().is_empty());
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
    assert_eq!(model.overlay().load_error.as_deref(), Some("no profile"));
}

#[test]
fn only_the_first_engine_failure_is_reported() {
    let mut driven = driven(&url_overlay());
    driven.page.engine_failed("the engine went");
    assert_eq!(
        driven.load(),
        (HtmlLoadState::Failed, Some("the engine went".to_owned()))
    );
    driven.page.engine_failed("and again");
    assert_eq!(driven.model.pending(), 0, "the first failure stands");
    assert!(!driven.page.wants_native());
}

#[test]
fn a_file_page_with_a_grant_loads_through_the_grant_and_shares_its_root() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("page.html");
    std::fs::write(&path, "<p>page</p>").unwrap();
    let path = path.to_string_lossy().into_owned();
    let source = overlay(HtmlSource::File {
        path: path.clone(),
        grant_root: Some(directory.path().to_string_lossy().into_owned()),
    });
    let driven = realized(&source);
    assert_eq!(
        driven.view.take(),
        [Call::Load(scheme::granted_address(&path).unwrap())]
    );
    let root = driven.page.grant().root.lock().unwrap();
    assert_eq!(*root, policy::GrantRoot::new(directory.path()));
}

#[test]
fn a_file_page_named_by_a_relative_path_fails() {
    let source = overlay(HtmlSource::File {
        path: "relative.html".to_owned(),
        grant_root: Some("relative".to_owned()),
    });
    let mut driven = realized(&source);
    assert!(driven.view.take().is_empty());
    assert_eq!(
        driven.load(),
        (
            HtmlLoadState::Failed,
            Some("not an absolute path: relative.html".to_owned())
        )
    );
}

#[gpui_kit::test]
fn a_move_to_the_text_of_another_page_is_refused_under_its_own_address(cx: &mut TestAppContext) {
    let other = scheme::text_address(uuid::Uuid::new_v4());
    let (file, _file) = file_overlay("<p>text page</p>");
    for source in [file, url_overlay()] {
        let moves = |driven: &Driven, uri: &str, id| {
            let navigation = navigation(uri, true, false, false, id);
            let allowed = driven.page.allows(&navigation);
            (Report::Navigation { navigation, allowed }, allowed)
        };
        let mut loading = realized(&source);
        let (report, allowed) = moves(&loading, &other, 4);
        loading.report(report, cx);
        let blocked = (HtmlLoadState::Failed, Some(format!("navigation blocked: {other}")));
        assert_eq!((allowed, loading.load()), (false, blocked));

        let mut shown = realized(&source);
        start_navigations(&mut shown, &[5], cx);
        shown.report(Report::Committed, cx);
        completes(&shown, 5, 200, cx);
        let (report, allowed) = moves(&shown, &other, 6);
        shown.report(report, cx);
        assert_eq!((allowed, shown.load()), (false, (HtmlLoadState::Loaded, None)));
    }
}

#[test]
fn a_file_page_without_a_grant_loads_only_its_text_address() {
    let (source, _file) = file_overlay("<p>text page</p>");
    let driven = realized(&source);
    let id = driven.page.id();
    assert_eq!(driven.view.take(), [Call::Load(scheme::text_address(id))]);
    for (user, redirect) in [(true, false), (false, true), (false, false)] {
        assert!(
            !driven.page.allows(&navigation(OUTSIDE, true, user, redirect, 1)),
            "a navigation ahead of the load does not take its place"
        );
    }
    let own = navigation(&scheme::text_address(id), true, true, false, 2);
    assert!(driven.page.allows(&own), "its own load");
}

#[gpui_kit::test]
fn a_file_page_that_loads_itself_again_is_left_to_the_engine(cx: &mut TestAppContext) {
    let (source, _file) = file_overlay("<p>first</p>");
    let mut driven = driven(&source);
    let address = scheme::text_address(driven.page.id());
    goes_ahead(&driven, navigation(&address, true, true, false, 1), cx);
    // the second load comes before the end of the first one
    goes_ahead(&driven, reload_of(&address, 2), cx);
    driven.report(cancelled(1), cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    completes(&driven, 2, 200, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    for own in [
        reload_of(&format!("{address}#loaded"), 3),
        navigation(&address, true, false, false, 4),
        navigation(&format!("{address}?page=2#part"), true, false, false, 5),
    ] {
        let id = own.id;
        goes_ahead(&driven, own, cx);
        assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
        completes(&driven, id, 200, cx);
        assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    }
    assert!(driven.view.take().is_empty(), "the engine alone loads it");
}

/// The reason is the page's, whether the engine shows the refusal's text or ends the load as an error page.
#[gpui_kit::test]
fn a_page_whose_file_cannot_be_read_fails_with_the_reason_until_it_can(cx: &mut TestAppContext) {
    let (source, _file) = file_overlay("<p>first</p>");
    let mut driven = driven(&source);
    let address = scheme::text_address(driven.page.id());
    for (id, success) in [(1, true), (3, false)] {
        let refusal = ("about:blank?page=2".to_owned(), "the file went away".to_owned());
        goes_ahead(
            &driven,
            navigation(&format!("{address}?page=2"), true, false, false, id),
            cx,
        );
        driven.page.grant().refused.lock().unwrap().replace(refusal);
        driven.report(Report::Source(format!("{address}?page=2")), cx);
        driven.report(Report::Committed, cx);
        let ended = Report::Completed {
            id,
            success,
            status: 0,
            http: 403,
        };
        driven.report(ended, cx);
        assert_eq!(
            driven.load(),
            (HtmlLoadState::Failed, Some("the file went away".to_owned()))
        );
        goes_ahead(&driven, reload_of(&format!("{address}?page=2"), id + 1), cx);
        completes(&driven, id + 1, 200, cx);
        assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    }
}

#[test]
fn a_text_address_is_for_the_main_frame_of_the_page_it_names() {
    let (source, _file) = file_overlay("<p>first</p>");
    let file = driven(&source);
    let url = driven(&url_overlay());
    let own = scheme::text_address(file.page.id());
    let site = own.replace(&file.page.id().to_string(), "example.com");
    for (driven, uri, main_frame) in [
        (&file, own.clone(), false),
        (&file, format!("{own}?page=2"), false),
        (&file, format!("{own}logo.png"), true),
        (&file, scheme::text_address(url.page.id()), true),
        (&file, site.clone(), true),
        (&file, format!("{site}?page=2"), true),
        (&url, format!("{site}?page=2"), true),
        (&url, scheme::text_address(url.page.id()), true),
    ] {
        let refused = navigation(&uri, main_frame, true, false, 1);
        assert!(!driven.page.allows(&refused), "{uri}");
    }
    assert!(
        file.page
            .allows(&navigation(&format!("{own}?page=2"), true, false, false, 1))
    );
}

#[test]
fn an_html_replica_loads_through_its_own_protocol() {
    let source = overlay(HtmlSource::Replica {
        path: "/docs/a b.html".to_owned(),
        content: ReplicaContent::Html,
    });
    let driven = realized(&source);
    let id = driven.page.id();
    assert_eq!(
        driven.view.take(),
        [Call::Load(scheme::replica_address(id, "/docs/a b.html").unwrap())]
    );
}

#[test]
fn a_built_document_shows_through_the_text_protocol_only_when_it_is_the_latest_read() {
    let source = overlay(HtmlSource::Image {
        path: "image.png".to_owned(),
    });
    let mut driven = realized(&source);
    assert!(driven.view.take().is_empty(), "the document is read on a worker first");
    let page = Rc::clone(&driven.page);
    let stale = page.document_generation.next();
    let current = page.document_generation.next();
    page.document_loaded(stale, Ok(Built::Html("<p>stale</p>".to_owned())));
    assert!(driven.view.take().is_empty(), "a superseded read is dropped");
    page.document_loaded(current, Ok(Built::Html("<p>page</p>".to_owned())));
    assert_eq!(driven.view.take(), [Call::Load(scheme::text_address(page.id()))]);
    assert_eq!(page.text().lock().unwrap().as_deref(), Some("<p>page</p>"));
    read_finishes(&page, Err("the file went away".to_owned()));
    assert_eq!(
        driven.load(),
        (HtmlLoadState::Failed, Some("the file went away".to_owned()))
    );
}

fn picture(byte: u8) -> Built {
    Built::Picture(super::super::super::documents::StagedFile {
        mime_type: "image/png".to_owned(),
        bytes: vec![byte],
    })
}

/// Upstream's `testAnImagePageLoadsItsPictureThroughThePageScheme` at the page: the document names the picture at its
/// load's address under the replica protocol, never as base64, and that address serves the bytes once, to this page
/// alone.
#[test]
fn an_image_pages_picture_is_served_once_through_the_replica_protocol() {
    let source = overlay(HtmlSource::Image {
        path: "image.png".to_owned(),
    });
    let image = driven(&source);
    let page = Rc::clone(&image.page);
    assert!(page.serves_staged());
    let generation = page.document_generation.next();
    page.document_loaded(generation, Ok(picture(9)));
    assert_eq!(image.view.take(), [Call::Load(scheme::text_address(page.id()))]);
    let html = page.text().lock().unwrap().clone().unwrap();
    let path = format!("/image/{generation}");
    let app = ngterm_core::html::replica_url(page.id(), &path).unwrap();
    let engine = scheme::staged_address(&app).unwrap();
    assert!(html.contains(&format!("src=\"{engine}\"")), "{html}");
    assert!(!html.contains("base64"), "{html}");

    let other = ngterm_core::html::replica_url(Uuid::from_u128(1), &path).unwrap();
    assert_eq!(page.serve_staged(other.as_str()), Err(policy::NOT_THIS_PAGE.to_owned()));
    assert_eq!(page.serve_staged(app.as_str()), Ok(("image/png".to_owned(), vec![9])));
    assert_eq!(
        page.serve_staged(app.as_str()),
        Err(policy::NOT_THIS_PAGE.to_owned()),
        "an address serves its load once"
    );
    assert!(!driven(&url_overlay()).page.serves_staged());
}

fn pdf_source() -> HtmlOverlay {
    overlay(HtmlSource::Pdf {
        path: std::env::temp_dir().join("paper.pdf").to_string_lossy().into_owned(),
    })
}

/// The page is the file itself: it loads behind the network filter from its own address, which serves the bytes once.
#[gpui_kit::test]
fn a_pdf_page_loads_its_file_once_behind_the_network_filter(cx: &mut TestAppContext) {
    let pdf = driven(&pdf_source());
    let page = Rc::clone(&pdf.page);
    assert!(page.serves_staged());
    let generation = page.document_generation.next();
    let file = super::super::super::documents::StagedFile {
        mime_type: "application/pdf".to_owned(),
        bytes: b"%PDF-1.7".to_vec(),
    };
    page.document_loaded(generation, Ok(Built::Pdf(file)));
    assert_eq!(
        pdf.view.take(),
        [Call::WillLoadPdf(b"%PDF-1.7".to_vec())],
        "the filter is not in place yet"
    );
    pdf.report(Report::NetworkFilterInstalled, cx);
    let app = ngterm_core::html::replica_url(page.id(), &format!("/pdf/{generation}")).unwrap();
    let address = scheme::staged_address(&app).unwrap();
    assert_eq!(pdf.view.take(), [Call::Load(address.clone())]);
    assert!(
        !page.decides(&navigation("https://example.com/", true, true, false, 1)),
        "a click ahead of the load does not take its place"
    );
    // WebView2 counts the app's own load as the user's, and spells the host in lowercase
    let own = navigation(&address.to_lowercase(), true, true, false, 2);
    assert!(page.decides(&own), "its own load");
    assert_eq!(
        page.serve_staged(app.as_str()),
        Ok(("application/pdf".to_owned(), b"%PDF-1.7".to_vec()))
    );
    assert!(page.serve_staged(app.as_str()).is_err(), "once");
    assert!(
        !page.decides(&own),
        "a click on the same address is no load of the app's"
    );
}

/// Edge's viewer names a file with no title after the address of its load, which says nothing to the user.
#[gpui_kit::test]
fn a_pdf_page_shows_the_title_of_the_file_and_never_its_address(cx: &mut TestAppContext) {
    let mut pdf = driven(&pdf_source());
    let page = Rc::clone(&pdf.page);
    let address = |load: u64| {
        let app = ngterm_core::html::replica_url(page.id(), &format!("/pdf/{load}")).unwrap();
        scheme::staged_address(&app).unwrap()
    };
    let interim = |load: u64| address(load).split_once("://").unwrap().1.to_owned();
    let mut shows = |report: Report, shown: Option<&str>| {
        let sent = format!("{report:?}");
        pdf.report(report, cx);
        pdf.model.drain();
        let title = pdf.model.overlay().current.clone().unwrap().title;
        assert_eq!(title.as_deref(), shown, "{sent}");
    };

    let first = page.document_generation.next();
    shows(Report::Source(address(first)), None);
    shows(Report::Title("A paper".to_owned()), Some("A paper"));
    shows(Report::Title(interim(first)), None);
    let papers = format!("{first} papers");
    shows(Report::Title(papers.clone()), Some(&papers));
    shows(Report::Title(first.to_string()), None);

    let second = page.document_generation.next();
    shows(Report::Title(second.to_string()), None);
    shows(Report::Title(first.to_string()), None);
    shows(Report::Source(address(second)), None);
    shows(Report::Title(interim(second)), None);
    shows(Report::Title("A paper".to_owned()), Some("A paper"));
}

/// The engine's own viewer draws the file, so a new theme reaches the page as dark or light alone.
#[gpui_kit::test]
fn a_pdf_page_follows_dark_and_light_without_a_reload(cx: &mut TestAppContext) {
    let pdf = driven(&pdf_source());
    for (background, dark) in [("#fafafa", false), ("#101010", true)] {
        let colors = super::super::super::panel::TerminalColors {
            background: Some(background.to_owned()),
            foreground: Some("#808080".to_owned()),
            palette: Vec::new(),
        };
        cx.update(|cx| pdf.page.apply_theme(&colors, cx));
        assert_eq!(pdf.view.take(), [Call::Dark(dark)]);
    }
}

/// Upstream's `testAFailedReloadStaysFailedWhenTheEarlierLoadReportsLate`: a reload whose read failed stays failed when
/// the earlier document's load starts and ends late, and its picture is no longer served.
#[gpui_kit::test]
fn a_failed_reload_stays_failed_when_the_earlier_load_reports_late(cx: &mut TestAppContext) {
    let source = overlay(HtmlSource::Image {
        path: "image.png".to_owned(),
    });
    let mut driven = driven(&source);
    let page = Rc::clone(&driven.page);
    let earlier = page.document_generation.next();
    page.document_loaded(earlier, Ok(picture(1)));
    read_finishes(&page, Err("not a png, jpg, gif or webp image: /a".to_owned()));
    let late = [
        Report::Navigation {
            navigation: navigation(&scheme::text_address(page.id()), true, false, false, 7),
            allowed: true,
        },
        Report::Committed,
        Report::Completed {
            id: 7,
            success: true,
            status: 0,
            http: 200,
        },
    ];
    for report in late {
        driven.report(report, cx);
    }
    assert_eq!(
        driven.load(),
        (
            HtmlLoadState::Failed,
            Some("not a png, jpg, gif or webp image: /a".to_owned())
        )
    );
    let app = ngterm_core::html::replica_url(page.id(), &format!("/image/{earlier}")).unwrap();
    assert!(page.serve_staged(app.as_str()).is_err());

    // the earlier load ended, so the next one reports again
    read_finishes(&page, Ok("<p>next</p>".to_owned()));
    driven.report(
        Report::Navigation {
            navigation: navigation(&scheme::text_address(page.id()), true, false, false, 8),
            allowed: true,
        },
        cx,
    );
    driven.report(Report::Committed, cx);
    driven.report(
        Report::Completed {
            id: 8,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load().0, HtmlLoadState::Loaded);
}

#[gpui_kit::test]
fn a_document_that_blocks_the_network_waits_for_its_filter(cx: &mut TestAppContext) {
    let source = document_overlay();
    let driven = driven(&source);
    driven.page.load_original();
    assert!(driven.view.take().is_empty(), "the filter is not in place");
    driven.report(Report::NetworkFilterInstalled, cx);
    assert_eq!(driven.view.take(), [Call::Load(scheme::text_address(driven.page.id()))]);
    driven.report(Report::NetworkFilterInstalled, cx);
    assert!(driven.view.take().is_empty(), "the filter's report loads once");
}

#[gpui_kit::test]
fn a_filter_that_could_not_be_installed_fails_the_page_for_every_load(cx: &mut TestAppContext) {
    let source = document_overlay();
    let mut driven = driven(&source);
    driven.report(Report::NetworkFilterFailed("no filter".to_owned()), cx);
    assert_eq!(
        driven.load(),
        (
            HtmlLoadState::Failed,
            Some(errors::NETWORK_FILTER_UNAVAILABLE.to_owned())
        )
    );
    driven.page.load_original();
    assert!(driven.view.take().is_empty());
    assert_eq!(driven.model.pending(), 1, "the load fails as the filter did");
}

// MARK: - the scripts and the canvas

#[test]
fn a_page_with_scripts_gets_the_helper_only_when_bridged_and_scripted() {
    let (mut file, _held) = file_overlay("");
    let guard = |page: &Page| page.scripts()[0].clone();
    let driven_page = realized(&file);
    assert_eq!(guard(&driven_page.page), bridge::GUARD_SCRIPT);
    assert_eq!(driven_page.page.scripts().len(), 2, "no helper without scripts");
    file.flags.javascript = true;
    let scripted = realized(&file);
    assert_eq!(scripted.page.scripts()[2], bridge::helper_script(RemotePeer::Ngterm));
    let mut url = url_overlay();
    url.flags.javascript = true;
    assert_eq!(realized(&url).page.scripts().len(), 2, "a URL page has no bridge");
}

#[test]
fn a_page_of_an_agterm_origin_gets_agterms_names() {
    let mut page = accepting();
    let named = |page: &HtmlOverlay, name: &str| {
        let scripts = realized(page).page.scripts().concat();
        [
            format!("(window, '{name}', "),
            format!("data-{name}"),
            format!("{name}:files"),
        ]
        .map(|part| scripts.contains(&part))
    };
    assert_eq!(
        (named(&page, "ngterm"), named(&page, "agterm")),
        ([true; 3], [false; 3])
    );
    page.app = RemotePeer::Agterm;
    assert_eq!(
        (named(&page, "ngterm"), named(&page, "agterm")),
        ([false; 3], [true; 3])
    );
}

#[test]
fn a_themed_page_shows_the_panel_canvas_and_a_url_page_keeps_the_browser_white() {
    let (file, _held) = file_overlay("");
    assert_eq!(
        realized(&file).page.canvas(),
        rgb8(&colors().background),
        "a file page's document shows the panel background"
    );
    assert_eq!(realized(&url_overlay()).page.canvas(), None);
}

// MARK: - the native window

#[gpui_kit::test]
fn the_native_window_is_placed_by_the_pump_alone_and_follows_the_keyboard(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    assert_eq!(driven.page.element().as_ref(), Some(&element));
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    assert!(
        driven.view.take().is_empty(),
        "placed from the pump, outside GPUI's callbacks"
    );
    driven.page.sync_native();
    let calls = driven.view.take();
    assert!(
        matches!(calls.as_slice(), [Call::Bounds(_), Call::Visible(true)]),
        "{calls:?}"
    );
    driven.page.sync_native();
    assert!(driven.view.take().is_empty(), "nothing moved");

    focus_element(&element, cx);
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Focus]);
    cx.update(|_, cx| driven.page.report(Report::Focus(true), cx));
    assert!(driven.page.holds_native_keyboard());
    driven.page.sync_native();
    assert!(driven.view.take().is_empty(), "the web view holds it already");

    cx.update(gpui_kit::Window::blur);
    cx.run_until_parked();
    driven.page.sync_native();
    assert_eq!(
        driven.view.take(),
        [Call::FocusParent],
        "the window takes the keyboard back"
    );
    driven.page.sync_native();
    assert!(driven.view.take().is_empty(), "the pump hands the keyboard back once");

    focus_element(&element, cx);
    driven.page.sync_native();
    assert_eq!(
        driven.view.take(),
        [Call::Focus],
        "the web view takes the keyboard again before it reports the loss"
    );
    cx.update(|_, cx| driven.page.apply(&driven.overlay, false, cx));
    driven.page.sync_native();
    assert_eq!(
        driven.view.take(),
        [Call::FocusParent, Call::Visible(false)],
        "a hidden page hands the keyboard back before it goes"
    );

    cx.update(|_, cx| driven.page.report(Report::Focus(false), cx));
    cx.update(|_, cx| driven.page.report(Report::Focus(true), cx));
    driven.page.sync_native();
    assert_eq!(
        driven.view.take(),
        [Call::FocusParent],
        "a hidden page hands back the keyboard that a late focus report gave it"
    );
    driven.page.sync_native();
    assert!(driven.view.take().is_empty(), "the pump hands it back once");
}

/// The user goes from a page to another program and comes back: no focus of the window moves, and the page must get the
/// keys.
#[gpui_kit::test]
fn a_shown_page_takes_back_the_keyboard_that_it_reported_lost(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    focus_element(&element, cx);
    driven.page.sync_native();
    cx.update(|_, cx| driven.page.report(Report::Focus(true), cx));
    driven.view.take();

    cx.update(|_, cx| driven.page.report(Report::Focus(false), cx));
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Focus]);
}

#[gpui_kit::test]
fn a_click_into_the_web_view_gives_its_element_the_windows_keyboard(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    // the pump's reports run outside any window's update
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    cx.run_until_parked();
    let focused = cx.update(|window, cx| element.read(cx).focus().is_focused(window));
    assert!(focused);
    cx.cx.update(|cx| driven.page.report(Report::Focus(false), cx));
    assert!(!driven.page.holds_native_keyboard());
}

/// `overlay`'s page in the right pane of a shown split whose focus is on the left.
fn right_pane_page(overlay: &HtmlOverlay) -> Driven {
    use ngterm_core::model::OverlayPane;
    let mut driven = driven(overlay);
    let (window, session) = (driven.model.window, driven.model.session);
    let store = driven.model.state.core.library_mut().store_mut(window).unwrap();
    store.close_overlay(session);
    store.set_split_visibility(session, true, None);
    store
        .open_html_overlay(session, Some(OverlayPane::Right), overlay.clone(), None, None)
        .unwrap();
    store.set_split_focus(session, false);
    driven
}

fn focuses_right(driven: &Driven) -> bool {
    let (window, session) = (driven.model.window, driven.model.session);
    let store = driven.model.state.core.library().store(window).unwrap();
    store.session(session).unwrap().focuses_split()
}

fn left_takes_the_focus(driven: &Driven) {
    let (window, session) = (driven.model.window, driven.model.session);
    crate::state::post(&driven.model.poster(), move |state| {
        let store = state.core.library_mut().store_mut(window).unwrap();
        store.set_split_focus(session, false);
    });
}

/// A click into a pane page's web view reports the split's focus at once, before the frame; the element's focus
/// listener reports nothing behind it, as a focus request may come between them (the deck reports a focus-in).
#[gpui_kit::test]
fn a_click_into_the_web_view_reports_the_split_focus_once_before_the_frame(cx: &mut TestAppContext) {
    let mut driven = right_pane_page(&url_overlay());
    let (_element, cx) = mounted(&driven, cx);
    // the test window draws, and runs the focus listener, when the update ends
    cx.cx.update(|cx| {
        driven.page.report(Report::Focus(true), cx);
        assert_eq!(
            driven.model.pending(),
            1,
            "the click reports the split's focus before the frame"
        );
    });
    assert!(
        driven.page.laid_out.get().focused,
        "the frame ran the element's focus listener"
    );
    assert_eq!(driven.model.pending(), 1, "the focus listener adds no report");
    driven.model.drain();
    assert!(focuses_right(&driven));
}

/// A press on the panel over a page that failed or waits for its first content moves the keyboard and the split's focus
/// to the page, as a click into the web view does.
#[gpui_kit::test]
fn a_press_on_the_panel_over_a_pane_page_takes_the_keyboard_and_the_split_focus(cx: &mut TestAppContext) {
    let mut failed = url_overlay();
    failed.load_state = HtmlLoadState::Failed;
    failed.load_error = Some("not found".to_owned());
    let mut waiting = url_overlay();
    waiting.replica_of = Some(uuid::Uuid::new_v4());
    waiting.load_state = HtmlLoadState::Loading;
    for (overlay, panel) in [(failed, "htmlOverlay.error"), (waiting, "htmlOverlay.loading")] {
        let mut driven = right_pane_page(&overlay);
        let (element, cx) = mounted(&driven, cx);
        cx.update(|_, cx| driven.show(cx));
        cx.run_until_parked();
        let corner = cx.debug_bounds(panel).expect(panel).origin + gpui_kit::point(px(8.), px(8.));
        cx.simulate_click(corner, gpui_kit::Modifiers::default());
        driven.model.drain();
        assert!(focuses_right(&driven), "{panel}");
        assert!(
            cx.update(|window, cx| element.read(cx).focus().is_focused(window)),
            "{panel}"
        );
    }
}

/// A page that loads again takes the keyboard back from its error text: the web view gets it with no click.
#[gpui_kit::test]
fn a_page_that_loads_again_takes_the_keyboard_of_its_error_text(cx: &mut TestAppContext) {
    let mut failed = url_overlay();
    failed.load_state = HtmlLoadState::Failed;
    failed.load_error = Some("not found".to_owned());
    let mut driven = driven(&failed);
    let (element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    let text = cx.debug_bounds("html-failure-error").unwrap().center();
    cx.simulate_click(text, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| element.read(cx).focus().is_focused(window)));
    driven.overlay.load_state = HtmlLoadState::Loaded;
    driven.overlay.load_error = None;
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    assert!(cx.update(|window, cx| element.read(cx).focus().is_focused(window)));
    assert!(driven.page.laid_out.get().focused, "the web view gets the keyboard");
}

/// The element taking the keyboard other than by a click (the deck) reports nothing to the model.
#[gpui_kit::test]
fn the_elements_own_focus_in_reports_nothing(cx: &mut TestAppContext) {
    let driven = right_pane_page(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    focus_element(&element, cx);
    assert!(driven.page.laid_out.get().focused, "the web view follows the element");
    assert_eq!(driven.model.pending(), 0);
}

/// The web view's report of a focus that the deck gave its element can come after a later focus request (on macOS from
/// a poll): the request holds, and the web view gives the keyboard back to where the request put it.
#[gpui_kit::test]
fn a_late_report_of_the_decks_focus_leaves_a_later_focus_request(cx: &mut TestAppContext) {
    let mut driven = right_pane_page(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    driven.page.sync_native();
    driven.view.take();
    focus_element(&element, cx);
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Focus]);
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent], "no report is necessary");
    let jobs = registry::jobs_for_the_test();
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    cx.run_until_parked();
    driven.model.drain();
    assert!(!focuses_right(&driven), "the request after the deck's focus holds");
    let focused = cx.update(|window, cx| element.read(cx).focus().is_focused(window));
    assert!(!focused, "the element does not take the window's keyboard back");
    assert!(
        matches!(jobs.try_recv(), Ok(registry::Job::Sync(id)) if id == driven.page.id()),
        "the late focus report asks the pump for a sync"
    );
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent]);
}

/// `session.focus pane=left` as the app runs it: the split's focus and the window's keyboard go to the left pane.
fn left_takes_the_keyboard(driven: &Driven, cx: &mut VisualTestContext) {
    left_takes_the_focus(driven);
    cx.update(|window, cx| {
        let left = cx.focus_handle();
        window.focus(&left, cx);
    });
    cx.run_until_parked();
}

fn script_click(driven: &Driven, cx: &mut VisualTestContext) {
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"input","click":true}}"#);
    cx.cx.update(|cx| driven.page.report(Report::Message(raw), cx));
}

/// `right_pane_page` mounted and shown, its web view placed.
fn shown_right_pane_page(cx: &mut TestAppContext) -> (Driven, &mut VisualTestContext) {
    let driven = right_pane_page(&url_overlay());
    let (_element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    driven.page.sync_native();
    driven.view.take();
    (driven, cx)
}

/// On Windows, the script's report of a click comes after the web view's focus report: a focus request between the
/// two holds, also when the pump took the web view's keyboard back before the script's report.
#[gpui_kit::test]
fn the_scripts_click_on_a_pane_page_leaves_a_later_focus_request(cx: &mut TestAppContext) {
    let (mut driven, cx) = shown_right_pane_page(cx);
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    driven.model.drain();
    assert!(
        focuses_right(&driven),
        "the click moves the split's focus to the page's pane"
    );
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent]);
    cx.cx.update(|cx| driven.page.report(Report::Focus(false), cx));
    script_click(&driven, cx);
    driven.model.drain();
    driven.page.sync_native();
    assert!(!focuses_right(&driven), "the request after the click holds");
    assert!(
        driven.view.take().is_empty(),
        "the web view does not take the keyboard back"
    );
}

/// On macOS, the web view's focus report of a click comes after the script's, from a poll: a focus request between the
/// two holds.
#[gpui_kit::test]
fn a_late_web_view_focus_after_the_scripts_click_leaves_a_later_focus_request(cx: &mut TestAppContext) {
    let (mut driven, cx) = shown_right_pane_page(cx);
    script_click(&driven, cx);
    driven.model.drain();
    assert!(
        focuses_right(&driven),
        "the script's click moves the split's focus to the page's pane"
    );
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    driven.page.sync_native();
    driven.view.take();
    let jobs = registry::jobs_for_the_test();
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    driven.model.drain();
    assert!(!focuses_right(&driven), "the request after the click holds");
    assert!(
        matches!(jobs.try_recv(), Ok(registry::Job::Sync(id)) if id == driven.page.id()),
        "the late focus report asks the pump for a sync"
    );
    driven.page.sync_native();
    assert_eq!(
        driven.view.take(),
        [Call::FocusParent],
        "the keyboard goes back to where the request put it"
    );
}

/// On macOS, the pump gives the web view the keyboard after the script's report of a click, and the web view's report
/// of that focus is the click's pair: a click back into the page soon after a focus request moves the split's focus.
#[gpui_kit::test]
fn a_click_back_after_the_pumps_focus_of_a_scripts_click_moves_the_split_focus(cx: &mut TestAppContext) {
    let (mut driven, cx) = shown_right_pane_page(cx);
    script_click(&driven, cx);
    cx.run_until_parked();
    driven.model.drain();
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Focus]);
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent]);
    cx.cx.update(|cx| driven.page.report(Report::Focus(false), cx));
    assert!(!focuses_right(&driven));
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    driven.model.drain();
    assert!(
        focuses_right(&driven),
        "the click back moves the split's focus to the page's pane"
    );
}

/// The web view's late report of a focus that the pump gave before the page hid: the hidden web view gives the
/// keyboard back.
#[gpui_kit::test]
fn a_late_focus_report_of_a_hidden_page_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    driven.page.sync_native();
    driven.view.take();
    focus_element(&element, cx);
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Focus]);
    cx.update(|_, cx| driven.page.apply(&driven.overlay, false, cx));
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent, Call::Visible(false)]);
    let jobs = registry::jobs_for_the_test();
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    assert!(
        matches!(jobs.try_recv(), Ok(registry::Job::Sync(id)) if id == driven.page.id()),
        "the late focus report asks the pump for a sync"
    );
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent]);
}

/// A click runs `window.close()`: the web view reports the loss of the keyboard as its own window goes, and the page
/// stays for the undo time of the closed session. `framed`: a frame and the pump come between the click and the close.
fn a_page_that_closed_itself_hands_the_keyboard_back(framed: bool, cx: &mut TestAppContext) {
    let (driven, cx) = shown_right_pane_page(cx);
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    if framed {
        cx.run_until_parked();
        driven.page.sync_native();
    }
    cx.cx.update(|cx| {
        driven.page.report(Report::Focus(false), cx);
        driven.page.report(Report::CloseRequested, cx);
        driven.page.apply(&driven.overlay, false, cx);
    });
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::FocusParent, Call::Visible(false)]);
    driven.page.sync_native();
    assert!(driven.view.take().is_empty(), "the pump hands it back once");
}

#[gpui_kit::test]
fn a_page_that_closed_itself_hands_back_the_keyboard_that_it_reported_lost(cx: &mut TestAppContext) {
    a_page_that_closed_itself_hands_the_keyboard_back(true, cx);
}

#[gpui_kit::test]
fn a_page_that_closed_itself_before_a_frame_hands_the_keyboard_back(cx: &mut TestAppContext) {
    a_page_that_closed_itself_hands_the_keyboard_back(false, cx);
}

/// A focus request that takes the window's keyboard after a click into the web view, before a frame drew the element
/// focused, gives the web view's keyboard back: no focus listener of the element runs for it, and no later report of
/// the click asks the pump for a sync (the script's report can pair with this one before the frame, or not come).
#[gpui_kit::test]
fn a_keyboard_that_left_before_the_frame_after_a_click_leaves_the_web_view(cx: &mut TestAppContext) {
    let (mut driven, cx) = shown_right_pane_page(cx);
    let window = cx.update(|window, _| window.window_handle());
    let jobs = registry::jobs_for_the_test();
    cx.cx.update(|cx| {
        driven.page.report(Report::Focus(true), cx);
        left_takes_the_focus(&driven);
        let left = cx.focus_handle();
        window.update(cx, |_, window, cx| window.focus(&left, cx)).unwrap();
    });
    cx.run_until_parked();
    driven.model.drain();
    assert!(!focuses_right(&driven), "the request after the click holds");
    while let Ok(job) = jobs.try_recv() {
        if matches!(job, registry::Job::Sync(id) if id == driven.page.id()) {
            driven.page.sync_native();
        }
    }
    assert_eq!(
        driven.view.take(),
        [Call::FocusParent],
        "the keyboard goes back to where the request put it"
    );
}

/// A press that only the web view reports (an iframe's, a scrollbar's) does not take the script's report of a later
/// click as its pair.
#[gpui_kit::test]
fn a_click_report_left_without_its_pair_leaves_a_later_click_alone(cx: &mut TestAppContext) {
    let (mut driven, cx) = shown_right_pane_page(cx);
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    let backdated = driven
        .page
        .unpaired_click
        .get()
        .map(|(report, at)| (report, at.checked_sub(CLICK_PAIRING).unwrap()));
    driven.page.unpaired_click.set(backdated);
    driven.model.drain();
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    assert!(!focuses_right(&driven));
    script_click(&driven, cx);
    driven.model.drain();
    assert!(focuses_right(&driven), "the later click moves the split's focus back");
}

/// A click back into a web view that kept the keyboard after the split's focus moved away gives no new focus report
/// of the web view: the script's report of the click moves the split's focus back.
#[gpui_kit::test]
fn a_click_back_into_a_web_view_that_kept_the_keyboard_moves_the_split_focus(cx: &mut TestAppContext) {
    let mut driven = right_pane_page(&url_overlay());
    let (_element, cx) = mounted(&driven, cx);
    cx.cx.update(|cx| driven.page.report(Report::Focus(true), cx));
    script_click(&driven, cx);
    driven.model.drain();
    left_takes_the_keyboard(&driven, cx);
    driven.model.drain();
    assert!(!focuses_right(&driven));
    script_click(&driven, cx);
    driven.model.drain();
    assert!(focuses_right(&driven), "the second click moves the split's focus back");
}

#[gpui_kit::test]
fn a_session_moved_to_another_window_reparents_the_web_view(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    let handle = cx.update(|window, _| window.window_handle());
    driven.page.place(Bounds {
        x: 1.,
        y: 2.,
        width: 3.,
        height: 4.,
    });
    driven.page.sync_native();
    driven.view.take();
    driven.page.set_element(element.downgrade(), handle, 22);
    assert_eq!(driven.page.element_window(), Some(handle));
    driven.page.sync_native();
    assert_eq!(driven.view.take(), [Call::Reparent(22)]);
}

#[gpui_kit::test]
fn a_layer_the_app_draws_and_a_failure_hide_the_native_window(cx: &mut TestAppContext) {
    let mut driven = driven(&url_overlay());
    let (_element, cx) = mounted(&driven, cx);
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    assert!(driven.page.wanted().visible);
    cx.update(|window, cx| registry::set_covered(window, true, cx));
    assert!(
        !driven.page.wanted().visible,
        "the app's drawing sits under a native window"
    );
    cx.update(|window, cx| registry::set_covered(window, false, cx));
    assert!(driven.page.wanted().visible);
    driven.overlay.load_state = HtmlLoadState::Failed;
    cx.update(|_, cx| driven.show(cx));
    assert!(
        !driven.page.wanted().visible,
        "the failure is drawn where the page would be"
    );
}

#[gpui_kit::test]
fn a_replica_awaiting_its_first_content_hides_the_native_window(cx: &mut TestAppContext) {
    let mut driven = driven(&url_overlay());
    let (_element, cx) = mounted(&driven, cx);
    driven.overlay.replica_of = Some(uuid::Uuid::new_v4());
    driven.overlay.load_state = HtmlLoadState::Loading;
    driven.overlay.content_shown = false;
    cx.update(|_, cx| driven.show(cx));
    cx.run_until_parked();
    assert!(
        !driven.page.wanted().visible,
        "the loading indicator is drawn where the page would be"
    );
    driven.overlay.content_shown = true;
    cx.update(|_, cx| driven.show(cx));
    assert!(driven.page.wanted().visible, "the first content shows the page");
}

#[test]
fn a_page_with_no_web_view_is_not_placed() {
    fake_native::install();
    let page = Page::new(
        &url_overlay(),
        None,
        colors(),
        Storage::Ephemeral,
        &crate::state::detached_poster(),
    );
    page.sync_native();
    assert_eq!(page.wanted(), Placement::default());
}

// MARK: - the theme

fn terminal(background: &str) -> TerminalColors {
    TerminalColors {
        background: Some(background.to_owned()),
        foreground: Some("#f0f0f0".to_owned()),
        palette: Vec::new(),
    }
}

#[gpui_kit::test]
fn a_file_page_reloads_once_its_new_theme_script_is_in_place(cx: &mut TestAppContext) {
    let (source, _held) = file_overlay("<p>page</p>");
    let driven = driven(&source);
    driven.report(Report::Committed, cx);
    let colors = terminal("#102030");
    cx.update(|cx| driven.page.apply_theme(&colors, cx));
    let next = PanelColors::resolve(&colors, None).theme();
    assert_eq!(driven.page.theme(), next);
    assert_eq!(
        driven.view.take(),
        [
            Call::Theme(bridge::theme_script(&next.script(true, RemotePeer::Ngterm))),
            Call::Background((0x10, 0x20, 0x30))
        ]
    );
    driven.report(Report::ThemeInstalled, cx);
    assert_eq!(driven.view.take(), [Call::Load(scheme::text_address(driven.page.id()))]);
    driven.report(Report::ThemeInstalled, cx);
    assert!(driven.view.take().is_empty(), "one reload for one change");
    cx.update(|cx| driven.page.apply_theme(&colors, cx));
    assert!(driven.view.take().is_empty(), "the same theme changes nothing");
}

#[gpui_kit::test]
fn a_url_page_wears_a_new_theme_at_its_next_load(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let colors = terminal("#102030");
    cx.update(|cx| driven.page.apply_theme(&colors, cx));
    let next = PanelColors::resolve(&colors, None).theme();
    assert_eq!(
        driven.view.take(),
        [Call::Theme(bridge::theme_script(
            &next.script(false, RemotePeer::Ngterm)
        ))],
        "no reload and no canvas for a URL page"
    );
}

#[gpui_kit::test]
fn a_new_theme_of_an_agterm_page_has_agterms_names(cx: &mut TestAppContext) {
    let mut source = url_overlay();
    source.app = RemotePeer::Agterm;
    let driven = driven(&source);
    cx.update(|cx| driven.page.apply_theme(&terminal("#102030"), cx));
    let calls = driven.view.take();
    let [Call::Theme(script)] = calls.as_slice() else {
        panic!("a theme alone");
    };
    assert!(
        script.contains("--agterm-background: #102030; ") && !script.contains("--ngterm-"),
        "{script}"
    );
}

#[gpui_kit::test]
fn an_image_wears_no_theme_but_a_closed_page_follows_nothing(cx: &mut TestAppContext) {
    let image = driven(&overlay(HtmlSource::Image {
        path: "image.png".to_owned(),
    }));
    let colors = terminal("#102030");
    cx.update(|cx| image.page.apply_theme(&colors, cx));
    assert!(image.view.take().is_empty());
    assert_eq!(
        image.page.colors().background,
        PanelColors::resolve(&colors, None).background
    );

    let closed = driven(&url_overlay());
    cx.update(|cx| {
        closed.page.close(cx);
        closed.page.apply_theme(&colors, cx);
    });
    assert_eq!(closed.page.theme(), self::colors().theme());
}

#[gpui_kit::test]
fn a_new_theme_before_the_web_view_exists_fails_a_page_without_a_store(cx: &mut TestAppContext) {
    let (source, _held) = file_overlay("<p>page</p>");
    fake_native::install();
    let mut model = Model::new(&source);
    let unavailable = Storage::Unavailable("no profile".to_owned());
    let page = Page::new(&source, None, colors(), unavailable, &model.poster());
    cx.update(|cx| page.apply_theme(&terminal("#102030"), cx));
    model.drain();
    assert_eq!(model.overlay().load_error.as_deref(), Some("no profile"));
}

#[gpui_kit::test]
fn a_text_page_waits_for_its_web_view_before_building_for_a_new_theme(cx: &mut TestAppContext) {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("notes.txt");
    std::fs::write(&path, "hello").unwrap();
    let source = overlay(HtmlSource::Text {
        path: path.to_string_lossy().into_owned(),
        line: None,
    });
    fake_native::install();
    let model = Model::new(&source);
    let page = Page::new(&source, None, colors(), Storage::Ephemeral, &model.poster());
    assert!(page.text_bridge.is_some() && page.native().is_none());
    cx.update(|cx| page.apply_theme(&terminal("#102030"), cx));
    assert_eq!(model.pending(), 0, "no document build posts to the model yet");
    assert!(page.text().lock().unwrap().is_none());
    let (view, _probe) = FakeView::made();
    page.realized(view);
    assert!(model.pending() > 0, "the first build starts once the web view exists");
}

// MARK: - the navigation policy

#[test]
fn the_policy_answers_for_the_pages_origin_and_never_for_its_own_addresses() {
    let driven = driven(&url_overlay());
    let page = &driven.page;
    assert!(page.allows(&navigation("https://example.invalid/other", true, false, false, 1)));
    assert!(
        !page.allows(&navigation(OUTSIDE, true, true, false, 2)),
        "another origin is offered, not followed"
    );
    assert!(
        page.allows(&navigation(OUTSIDE, false, false, false, 3)),
        "a frame may embed another origin"
    );
    assert!(!page.allows(&navigation("file:///C:/secret.html", true, true, false, 4)));
    let foreign = format!("{}secret", scheme::text_address(page.id()));
    assert!(
        !page.allows(&navigation(&foreign, true, false, false, 5)),
        "the text protocol serves one document"
    );
    assert!(!page.allows(&navigation("not a url", true, true, false, 6)));
}

#[gpui_kit::test]
fn a_closed_page_allows_nothing_and_reports_nothing(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    cx.update(|cx| driven.page.close(cx));
    assert!(!driven.page.active());
    assert!(
        !driven
            .page
            .allows(&navigation("https://example.invalid/other", true, false, false, 1))
    );
    driven.report(
        Report::Navigation {
            navigation: navigation(OUTSIDE, true, false, false, 2),
            allowed: false,
        },
        cx,
    );
    driven.report(
        Report::Navigation {
            navigation: navigation(NEXT, true, false, false, 3),
            allowed: true,
        },
        cx,
    );
    driven.report(Report::Committed, cx);
    driven.report(Report::Source(NEXT.to_owned()), cx);
    driven.report(Report::TextPage("{}".to_owned()), cx);
    cx.update(|cx| driven.page.apply(&driven.overlay, true, cx));
    driven.page.focused();
    driven.page.user_input(false);
    assert_eq!(driven.model.pending(), 0);
    assert!(driven.view.take().is_empty());
}

// MARK: - the load and the page shown

#[gpui_kit::test]
fn a_load_is_reported_from_start_to_finish_with_the_page_it_shows(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.view.take();
    assert_eq!(driven.load().0, HtmlLoadState::Loading);
    driven.report(
        Report::Navigation {
            navigation: navigation(NEXT, true, false, false, 7),
            allowed: true,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    driven.report(Report::Source(NEXT.to_owned()), cx);
    driven.report(Report::Title("Next".to_owned()), cx);
    driven.report(
        Report::History {
            back: true,
            forward: false,
        },
        cx,
    );
    driven.report(Report::Committed, cx);
    driven.report(
        Report::Completed {
            id: 7,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    let shown = driven.model.overlay().current.clone().unwrap();
    assert_eq!(shown.page, NEXT);
    assert_eq!(shown.title.as_deref(), Some("Next"));
    assert!(shown.can_go_back && !shown.can_go_forward);
    assert_eq!(driven.page.browser_url().unwrap().as_str(), NEXT);
}

#[gpui_kit::test]
fn a_fast_reload_reports_its_end_before_the_model_applies_its_start(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(
        Report::Completed {
            id: 1,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load().0, HtmlLoadState::Loaded);
    driven.overlay = driven.model.overlay().clone();
    cx.update(|cx| driven.show(cx));

    driven.report(
        Report::Navigation {
            navigation: navigation(NEXT, true, false, false, 2),
            allowed: true,
        },
        cx,
    );
    driven.report(Report::Committed, cx);
    driven.report(
        Report::Completed {
            id: 2,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

#[gpui_kit::test]
fn an_http_error_is_a_page_unless_the_apps_own_protocol_refused_the_read(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(
        Report::Completed {
            id: 1,
            success: true,
            status: 0,
            http: 404,
        },
        cx,
    );
    assert_eq!(driven.load().0, HtmlLoadState::Loaded);

    driven.page.load_original();
    driven.report(Report::Source(NEXT.to_owned()), cx);
    driven
        .page
        .grant()
        .refused
        .lock()
        .unwrap()
        .replace((NEXT.to_owned(), "outside the grant".to_owned()));
    driven.report(
        Report::Completed {
            id: 2,
            success: true,
            status: 0,
            http: 403,
        },
        cx,
    );
    assert_eq!(
        driven.load(),
        (HtmlLoadState::Failed, Some("outside the grant".to_owned()))
    );

    driven
        .page
        .grant()
        .refused
        .lock()
        .unwrap()
        .replace(("https://other.invalid/".to_owned(), "another address".to_owned()));
    driven.page.load_original();
    driven.report(
        Report::Completed {
            id: 3,
            success: true,
            status: 0,
            http: 403,
        },
        cx,
    );
    assert_eq!(
        driven.load().0,
        HtmlLoadState::Loaded,
        "a refusal of another address is not this load's"
    );
}

/// A Markdown page that follows its links: `README.md` and `sub/guide.md` in a folder of their own.
fn link_overlay() -> (TempDir, HtmlOverlay) {
    let directory = TempDir::new().unwrap();
    std::fs::create_dir(directory.path().join("sub")).unwrap();
    std::fs::write(directory.path().join("README.md"), "# Read me").unwrap();
    std::fs::write(directory.path().join("sub/guide.md"), "# Guide").unwrap();
    let readme = directory.path().join("README.md").to_string_lossy().into_owned();
    let grant = ngterm_core::html::markdown_page::link_grant(&readme, "/nowhere");
    assert!(grant.is_some());
    let flags = ngterm_core::html::HtmlPageFlags {
        navigation: true,
        ..ngterm_core::html::HtmlPageFlags::default()
    };
    (
        directory,
        HtmlOverlay::linked(HtmlSource::Markdown { path: readme }, flags, grant),
    )
}

/// The engine's address of `name` in a link page's folder.
fn linked_address(source: &HtmlOverlay, name: &str) -> String {
    let root = std::path::Path::new(&source.markdown_links.as_ref().unwrap().root).join(name);
    scheme::markdown_address(source.id, &root.to_string_lossy()).unwrap()
}

/// A loaded link page that follows a link to `sub/guide.md`, its load in flight.
fn following_a_link(source: &HtmlOverlay, cx: &mut TestAppContext) -> Driven {
    let mut driven = realized(source);
    driven.report(Report::Committed, cx);
    driven.report(
        Report::Completed {
            id: 1,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    driven.report(
        Report::Navigation {
            navigation: navigation(&linked_address(source, "sub/guide.md"), true, true, false, 2),
            allowed: true,
        },
        cx,
    );
    assert_eq!(driven.load().0, HtmlLoadState::Loading);
    driven
}

#[test]
fn a_link_page_loads_its_file_through_the_page_protocol() {
    let (_directory, source) = link_overlay();
    let grant = source.markdown_links.clone().unwrap();
    let driven = realized(&source);
    let address = scheme::markdown_address(source.id, &grant.path).unwrap();
    assert!(driven.view.take().contains(&Call::Load(address)));
}

/// Upstream's `testAReplicaLinkPageKeepsItsDocumentWhenTheOriginCannotServeALink` and its link-following case on this
/// engine, which shows a failed read as a document: a Markdown page shown for another machine with a link grant loads
/// the grant's file through the page protocol; a followed link to a file of that machine, which this one does not
/// hold, is held until that machine's read answers. A refusal keeps the shown file, loaded and without an error; a read
/// document loads at the link's address and is served to that load once.
#[gpui_kit::test]
fn a_replica_link_page_follows_a_link_only_once_the_origin_read_it(cx: &mut TestAppContext) {
    let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
        path: "/nowhere/docs/README.md".to_owned(),
        root: "/nowhere/docs".to_owned(),
    };
    let flags = ngterm_core::html::HtmlPageFlags {
        navigation: true,
        ..ngterm_core::html::HtmlPageFlags::default()
    };
    let replica = HtmlSource::Replica {
        path: grant.path.clone(),
        content: ReplicaContent::Markdown,
    };
    let source = HtmlOverlay::linked(replica, flags, Some(grant.clone()));
    let mut driven = realized(&source);
    let readme = scheme::replica_address(source.id, &grant.path).unwrap();
    assert!(driven.view.take().contains(&Call::Load(readme.clone())));
    assert!(driven.page.allows(&navigation(&readme, true, false, false, 1)));
    driven.report(Report::Committed, cx);
    driven.report(
        Report::Completed {
            id: 1,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    let outside = scheme::replica_address(source.id, "/nowhere/other/x.md").unwrap();
    assert!(!driven.page.allows(&navigation(&outside, true, true, false, 2)));

    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 3);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    driven.report(
        Report::Completed {
            id: 3,
            success: false,
            status: OPERATION_CANCELED,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    driven
        .page
        .link_read(3, path.clone(), &guide, Err("unreadable markdown file".to_owned()));
    assert!(driven.view.take().is_empty(), "a refused link loads nothing");
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    assert_eq!(driven.page.take_link_document(&path), None);

    assert!(!driven.page.allows(&navigation(&guide, true, true, false, 4)));
    driven
        .page
        .link_read(3, path.clone(), &guide, Ok("<p>stale</p>".to_owned()));
    assert!(driven.view.take().is_empty(), "an earlier hold's read does nothing");
    driven
        .page
        .link_read(4, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert_eq!(driven.view.take(), [Call::Load(guide.clone())]);
    assert!(driven.page.allows(&navigation(&guide, true, false, false, 5)));
    assert_eq!(driven.page.take_link_document(&path).as_deref(), Some("<p>guide</p>"));
    assert_eq!(driven.page.take_link_document(&path), None);
}

/// A replica link page's own Markdown page and its address, realized, its first load committed at that address.
fn realized_replica_link_page(cx: &mut TestAppContext) -> (Driven, HtmlOverlay, String) {
    let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
        path: "/nowhere/docs/README.md".to_owned(),
        root: "/nowhere/docs".to_owned(),
    };
    let flags = ngterm_core::html::HtmlPageFlags {
        navigation: true,
        ..ngterm_core::html::HtmlPageFlags::default()
    };
    let replica = HtmlSource::Replica {
        path: grant.path.clone(),
        content: ReplicaContent::Markdown,
    };
    let source = HtmlOverlay::linked(replica, flags, Some(grant.clone()));
    let driven = realized(&source);
    let readme = scheme::replica_address(source.id, &grant.path).unwrap();
    driven.view.take();
    assert!(driven.page.allows(&navigation(&readme, true, false, false, 1)));
    driven.report(Report::Source(readme.clone()), cx);
    driven.report(Report::Committed, cx);
    (driven, source, readme)
}

/// The end of a navigation the policy refused.
fn cancelled(id: u64) -> Report {
    Report::Completed {
        id,
        success: false,
        status: OPERATION_CANCELED,
        http: 0,
    }
}

/// `WebView2` counts the app's first load as the user's too: a held one would leave a blank page in the history.
#[gpui_kit::test]
fn a_replica_link_pages_first_load_is_not_held(cx: &mut TestAppContext) {
    let (mut driven, _) = shown_as_the_users_load(cx);
    completes(&driven, 1, 200, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

/// The refusal's text is no file to keep: a reload of it is not held, and fails with the reason too.
#[gpui_kit::test]
fn a_replica_link_page_whose_file_the_origin_refuses_fails_and_so_does_its_reload(cx: &mut TestAppContext) {
    let (mut driven, readme) = shown_as_the_users_load(cx);
    let refusal = refuses(&driven, &readme);
    completes(&driven, 1, 403, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(refusal.clone())));
    reloads(&mut driven, cx);
    goes_ahead(&driven, navigation(&readme, true, true, false, 2), cx);
    completes(&driven, 2, 403, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(refusal)));

    reloads(&mut driven, cx);
    goes_ahead(&driven, navigation(&readme, true, true, false, 3), cx);
    completes(&driven, 3, 200, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

/// A request names no fragment, but the address the page shows keeps it.
#[gpui_kit::test]
fn a_replica_link_page_at_an_anchor_of_a_file_the_origin_refuses_fails(cx: &mut TestAppContext) {
    let (mut driven, readme) = shown_as_the_users_load(cx);
    completes(&driven, 1, 200, cx);
    let refusal = refuses(&driven, &readme);
    let anchor = navigation(&format!("{readme}#usage"), true, false, false, 2);
    goes_ahead(&driven, anchor, cx);
    completes(&driven, 2, 403, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(refusal)));
}

#[gpui_kit::test]
fn a_replica_link_page_keeps_its_file_when_the_origin_refuses_its_reload(cx: &mut TestAppContext) {
    let (mut driven, readme) = shown_as_the_users_load(cx);
    completes(&driven, 1, 200, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    reloads(&mut driven, cx);
    assert!(!driven.page.allows(&navigation(&readme, true, true, false, 2)));
    assert_eq!(driven.load().0, HtmlLoadState::Loading, "it waits for the origin");
    let refusal = Err("unreadable markdown file".to_owned());
    driven
        .page
        .link_read(2, "/nowhere/docs/README.md".to_owned(), &readme, refusal);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

/// `WebView2` counts a reload as the user's: at an anchor it is no move to that anchor, so it waits for the origin too.
#[gpui_kit::test]
fn a_replica_link_page_at_an_anchor_keeps_its_file_when_the_origin_refuses_its_reload(cx: &mut TestAppContext) {
    let (mut driven, anchor) = shown_at_an_anchor(cx);
    reloads(&mut driven, cx);
    holds(&driven, reload_of(&anchor, 2), cx);
    let refusal = Err("unreadable markdown file".to_owned());
    driven
        .page
        .link_read(2, "/nowhere/docs/README.md".to_owned(), &anchor, refusal);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    assert!(driven.view.take().is_empty(), "the shown file stays");
}

/// A load of the shown address with its fragment only scrolls, so the read file loads by a reload.
#[gpui_kit::test]
fn a_replica_link_pages_reload_at_an_anchor_shows_the_file_the_origin_read(cx: &mut TestAppContext) {
    let (mut driven, anchor) = shown_at_an_anchor(cx);
    reloads(&mut driven, cx);
    holds(&driven, reload_of(&anchor, 2), cx);
    driven.report(cancelled(2), cx);
    let path = "/nowhere/docs/README.md".to_owned();
    driven
        .page
        .link_read(2, path.clone(), &anchor, Ok("<p>changed</p>".to_owned()));
    assert_eq!(driven.view.take(), [Call::Reload]);
    assert!(driven.page.allows(&reload_of(&anchor, 3)), "its document is read");
    assert_eq!(driven.page.take_link_document(&path).as_deref(), Some("<p>changed</p>"));
}

/// The user's reload at an anchor replaces a link that waits for the origin.
#[gpui_kit::test]
fn a_replica_link_pages_reload_by_the_user_at_an_anchor_replaces_a_held_link(cx: &mut TestAppContext) {
    let (driven, anchor) = shown_at_an_anchor(cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(driven.page.id(), &path).unwrap();
    holds(&driven, navigation(&guide, true, true, false, 2), cx);
    driven.report(cancelled(2), cx);
    holds(&driven, reload_of(&anchor, 3), cx);
    driven.page.link_read(2, path, &guide, Ok("<p>guide</p>".to_owned()));
    assert!(driven.view.take().is_empty(), "the replaced link loads nothing");
}

/// A replica link page that shows its file at an anchor, and that address.
fn shown_at_an_anchor(cx: &mut TestAppContext) -> (Driven, String) {
    let (driven, _, readme) = realized_replica_link_page(cx);
    completes(&driven, 1, 200, cx);
    let anchor = format!("{readme}#usage");
    driven.report(Report::Source(anchor.clone()), cx);
    (driven, anchor)
}

/// A reload as `WebView2` reports it.
fn reload_of(uri: &str, id: u64) -> Navigation {
    Navigation {
        reload: true,
        ..navigation(uri, true, true, false, id)
    }
}

/// `navigation` waits for the origin's read.
fn holds(driven: &Driven, navigation: Navigation, cx: &mut TestAppContext) {
    assert!(!driven.page.allows(&navigation), "{navigation:?} is not held");
    let refused = Report::Navigation {
        navigation,
        allowed: false,
    };
    driven.report(refused, cx);
}

/// A Windows origin's replica link page whose first load, the user's as `WebView2` counts it, shows a document, and
/// that document's address.
fn shown_as_the_users_load(cx: &mut TestAppContext) -> (Driven, String) {
    let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
        path: r"\\?\D:\docs\README.md".to_owned(),
        root: r"\\?\D:\docs".to_owned(),
    };
    let flags = ngterm_core::html::HtmlPageFlags {
        navigation: true,
        ..ngterm_core::html::HtmlPageFlags::default()
    };
    let replica = HtmlSource::Replica {
        path: grant.path.clone(),
        content: ReplicaContent::Markdown,
    };
    let source = HtmlOverlay::linked(replica, flags, Some(grant.clone()));
    let driven = realized(&source);
    let readme = scheme::replica_address(source.id, &grant.path).unwrap();
    goes_ahead(&driven, navigation(&readme, true, true, false, 1), cx);
    (driven, readme)
}

/// `navigation` is not held and shows its document.
fn goes_ahead(driven: &Driven, navigation: Navigation, cx: &mut TestAppContext) {
    assert!(driven.page.allows(&navigation), "{navigation:?} is held");
    let uri = navigation.uri.clone();
    let allowed = Report::Navigation {
        navigation,
        allowed: true,
    };
    for report in [allowed, Report::Source(uri), Report::Committed] {
        driven.report(report, cx);
    }
}

fn completes(driven: &Driven, id: u64, http: i32, cx: &mut TestAppContext) {
    driven.report(
        Report::Completed {
            id,
            success: true,
            status: 0,
            http,
        },
        cx,
    );
}

/// The origin refuses the page's read of `address`: why.
fn refuses(driven: &Driven, address: &str) -> String {
    let refusal = "unreadable markdown file".to_owned();
    *driven.page.grant().refused.lock().unwrap() = Some((scheme::app_uri(address), refusal.clone()));
    refusal
}

/// The user reloads the shown document.
fn reloads(driven: &mut Driven, cx: &mut TestAppContext) {
    let id = driven.page.id();
    assert!(
        driven
            .model
            .state
            .core
            .reload_html_overlay(id, HtmlReloadTarget::Current)
    );
    let next = driven.model.overlay().clone();
    driven.view.take();
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert!(driven.view.take().contains(&Call::Reload));
}

/// `WebView2` drops a load that starts before the navigation it cancelled ended, and that navigation asks for its file
/// once more: the link loads at that end, with the document its read brought.
#[cfg(windows)]
#[gpui_kit::test]
fn a_replica_link_pages_read_link_loads_when_its_held_navigation_ended(cx: &mut TestAppContext) {
    let (driven, source, _) = realized_replica_link_page(cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow));
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    driven
        .page
        .link_read(2, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert!(driven.view.take().is_empty(), "the held navigation did not end yet");
    assert_eq!(driven.page.take_link_document(&path), None, "its own late read");
    driven.report(cancelled(2), cx);
    assert_eq!(driven.view.take(), [Call::Load(guide.clone())]);
    assert!(driven.page.allows(&navigation(&guide, true, true, false, 3)));
    assert_eq!(driven.page.take_link_document(&path).as_deref(), Some("<p>guide</p>"));
}

/// A step back while a read link waits for the end of its held navigation replaces that link.
#[cfg(windows)]
#[gpui_kit::test]
fn a_replica_link_pages_later_load_replaces_a_read_link(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    driven.page.link_read(2, path, &guide, Ok("<p>guide</p>".to_owned()));
    assert!(driven.page.allows(&navigation(&readme, true, false, false, 3)));
    driven.report(cancelled(2), cx);
    assert!(driven.view.take().is_empty(), "the replaced link loads nothing");
}

/// A load that goes ahead while a followed link waits for the origin's read replaces that link: the late read loads
/// nothing, and a read document whose load was replaced is not served to a later load of that file.
#[gpui_kit::test]
fn a_replica_link_pages_later_load_replaces_a_held_link(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    let back = navigation(&readme, true, false, false, 3);
    assert!(driven.page.allows(&back));
    driven
        .page
        .link_read(2, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert!(driven.view.take().is_empty(), "a replaced hold's read loads nothing");
    assert_eq!(driven.page.take_link_document(&path), None);

    assert!(!driven.page.allows(&navigation(&guide, true, true, false, 4)));
    driven
        .page
        .link_read(4, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert_eq!(driven.view.take(), [Call::Load(guide.clone())]);
    let reload = navigation(&readme, true, false, false, 5);
    assert!(driven.page.allows(&reload));
    assert_eq!(
        driven.page.take_link_document(&path),
        None,
        "a later read of the file asks the origin again"
    );
}

/// A followed link to a place in the document a replica link page shows scrolls there without the origin's read.
#[gpui_kit::test]
fn a_replica_link_pages_anchor_in_its_own_document_is_not_held(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    assert!(
        driven
            .page
            .allows(&navigation(&format!("{readme}#usage"), true, true, false, 2))
    );
    let guide = scheme::replica_address(source.id, "/nowhere/docs/sub/guide.md").unwrap();
    assert!(
        !driven
            .page
            .allows(&navigation(&format!("{guide}#usage"), true, true, false, 3)),
        "an anchor in another file waits for its read"
    );
}

/// `WKWebView` decides a move to an anchor in the shown document; that move loads nothing and keeps a held link.
#[gpui_kit::test]
fn a_replica_link_pages_anchor_keeps_a_held_link(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    driven.report(cancelled(2), cx);
    assert!(
        driven
            .page
            .allows(&navigation(&format!("{readme}#usage"), true, true, false, 3))
    );
    driven
        .page
        .link_read(2, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert_eq!(driven.view.take(), [Call::Load(guide.clone())]);
    assert!(
        driven
            .page
            .allows(&navigation(&format!("{readme}#install"), true, true, false, 4))
    );
    assert_eq!(driven.page.take_link_document(&path).as_deref(), Some("<p>guide</p>"));
}

/// A click on the shown anchor only scrolls to it again, so it keeps a held link.
#[gpui_kit::test]
fn a_replica_link_pages_click_on_the_shown_anchor_keeps_a_held_link(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    let anchor = format!("{readme}#usage");
    driven.report(Report::Source(anchor.clone()), cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    driven.report(cancelled(2), cx);
    assert!(driven.page.allows(&navigation(&anchor, true, true, false, 3)));
    driven
        .page
        .link_read(2, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert_eq!(driven.view.take(), [Call::Load(guide.clone())]);
    assert_eq!(driven.page.take_link_document(&path).as_deref(), Some("<p>guide</p>"));
}

/// A reload of a shown address with a fragment loads the document again, so it replaces a held link.
#[gpui_kit::test]
fn a_replica_link_pages_reload_at_an_anchor_replaces_a_held_link(cx: &mut TestAppContext) {
    let (driven, source, readme) = realized_replica_link_page(cx);
    let anchor = format!("{readme}#usage");
    driven.report(Report::Source(anchor.clone()), cx);
    let path = "/nowhere/docs/sub/guide.md".to_owned();
    let guide = scheme::replica_address(source.id, &path).unwrap();
    let follow = navigation(&guide, true, true, false, 2);
    assert!(!driven.page.allows(&follow), "held until the origin read the link");
    driven.report(
        Report::Navigation {
            navigation: follow,
            allowed: false,
        },
        cx,
    );
    assert!(driven.page.allows(&navigation(&anchor, true, false, false, 3)));
    driven
        .page
        .link_read(2, path.clone(), &guide, Ok("<p>guide</p>".to_owned()));
    assert!(driven.view.take().is_empty(), "a replaced hold's read loads nothing");
    assert_eq!(driven.page.take_link_document(&path), None);
}

#[gpui_kit::test]
fn a_link_pages_first_load_that_fails_fails_the_page(cx: &mut TestAppContext) {
    let (_directory, source) = link_overlay();
    let mut driven = realized(&source);
    driven.report(
        Report::Completed {
            id: 1,
            success: false,
            status: 13,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(error_text(13))));
}

#[gpui_kit::test]
fn a_link_pages_first_load_of_a_file_that_is_not_utf8_fails_with_why(cx: &mut TestAppContext) {
    let (_directory, source) = link_overlay();
    let grant = source.markdown_links.clone().unwrap();
    std::fs::write(&grant.path, [b'c', 0xe9]).unwrap();
    let mut driven = realized(&source);
    let first = navigation(
        &scheme::markdown_address(source.id, &grant.path).unwrap(),
        true,
        false,
        false,
        1,
    );
    assert!(!driven.page.allows(&first));
    driven.report(
        Report::Navigation {
            navigation: first,
            allowed: false,
        },
        cx,
    );
    let why = driven.load();
    assert_eq!(why.0, HtmlLoadState::Failed);
    let error = why.1.clone().unwrap_or_default();
    assert!(
        error.starts_with("not a UTF-8 text file: ") && error.ends_with("README.md"),
        "{error}"
    );
    driven.report(
        Report::Completed {
            id: 1,
            success: false,
            status: OPERATION_CANCELED,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), why);
}

#[gpui_kit::test]
fn a_link_pages_first_load_fails_with_the_refusal_its_decision_saw(cx: &mut TestAppContext) {
    let (_directory, source) = link_overlay();
    let grant = source.markdown_links.clone().unwrap();
    std::fs::write(&grant.path, [b'c', 0xe9]).unwrap();
    let mut driven = realized(&source);
    let first = navigation(
        &scheme::markdown_address(source.id, &grant.path).unwrap(),
        true,
        false,
        false,
        1,
    );
    assert!(!driven.page.allows(&first));
    std::fs::write(&grant.path, "# fixed").unwrap();
    driven.report(
        Report::Navigation {
            navigation: first,
            allowed: false,
        },
        cx,
    );
    let (state, error) = driven.load();
    assert_eq!(state, HtmlLoadState::Failed);
    assert!(
        error.unwrap_or_default().starts_with("not a UTF-8 text file: "),
        "the reason the load was cancelled for"
    );
}

#[gpui_kit::test]
fn a_followed_link_that_fails_keeps_the_shown_file(cx: &mut TestAppContext) {
    let (_directory, source) = link_overlay();
    let mut driven = following_a_link(&source, cx);
    driven.report(
        Report::Completed {
            id: 2,
            success: false,
            status: 13,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

#[gpui_kit::test]
fn a_refused_step_of_a_followed_link_keeps_the_shown_file(cx: &mut TestAppContext) {
    let (_directory, source) = link_overlay();
    let mut driven = following_a_link(&source, cx);
    driven.report(
        Report::Navigation {
            navigation: navigation(OUTSIDE, true, false, false, 3),
            allowed: false,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

#[test]
fn a_link_page_cancels_a_link_its_source_cannot_read() {
    let (directory, source) = link_overlay();
    std::fs::write(directory.path().join("sub/latin1.md"), [b'c', 0xe9]).unwrap();
    let driven = realized(&source);
    let follows = |name: &str| {
        driven
            .page
            .allows(&navigation(&linked_address(&source, name), true, true, false, 2))
    };
    assert!(follows("sub/guide.md"));
    assert!(!follows("sub/missing.md"));
    assert!(!follows("sub/latin1.md"));
}

#[gpui_kit::test]
fn a_failed_navigation_names_why_and_a_superseded_one_is_not_a_failure(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(
        Report::Completed {
            id: 1,
            success: false,
            status: OPERATION_CANCELED,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load().0, HtmlLoadState::Loading);
    driven.report(
        Report::Completed {
            id: 2,
            success: false,
            status: 13,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(error_text(13))));
}

#[gpui_kit::test]
fn a_navigation_a_newer_one_replaced_ends_as_neither_load_nor_failure(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    for id in [5, 6] {
        driven.report(
            Report::Navigation {
                navigation: navigation(NEXT, true, false, false, id),
                allowed: true,
            },
            cx,
        );
    }
    driven.report(Report::Committed, cx);
    // a replaced navigation can end aborted, not cancelled, when its document was loading
    driven.report(
        Report::Completed {
            id: 5,
            success: false,
            status: 9,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    driven.report(
        Report::Completed {
            id: 6,
            success: true,
            status: 0,
            http: 200,
        },
        cx,
    );
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

fn start_navigations(driven: &mut Driven, ids: &[u64], cx: &mut TestAppContext) {
    for &id in ids {
        driven.report(
            Report::Navigation {
                navigation: navigation(NEXT, true, false, false, id),
                allowed: true,
            },
            cx,
        );
    }
}

fn end_navigation(driven: &mut Driven, id: u64, status: i32, cx: &mut TestAppContext) {
    driven.report(
        Report::Completed {
            id,
            success: status == 0,
            status,
            http: if status == 0 { 200 } else { 0 },
        },
        cx,
    );
}

#[gpui_kit::test]
fn a_replaced_navigation_that_ends_before_the_newer_one_commits_waits_for_that_commit(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    start_navigations(&mut driven, &[5, 6], cx);
    end_navigation(&mut driven, 5, 9, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    driven.report(Report::Committed, cx);
    end_navigation(&mut driven, 6, 0, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

#[gpui_kit::test]
fn a_newer_navigation_cancelled_before_it_commits_leaves_the_earlier_end_to_settle_the_load(cx: &mut TestAppContext) {
    let mut ended_first = realized(&url_overlay());
    start_navigations(&mut ended_first, &[5], cx);
    ended_first.report(Report::Committed, cx);
    start_navigations(&mut ended_first, &[6], cx);
    end_navigation(&mut ended_first, 5, 0, cx);
    assert_eq!(ended_first.load(), (HtmlLoadState::Loading, None));
    end_navigation(&mut ended_first, 6, OPERATION_CANCELED, cx);
    assert_eq!(ended_first.load(), (HtmlLoadState::Loaded, None));

    let mut ended_last = realized(&url_overlay());
    start_navigations(&mut ended_last, &[5], cx);
    ended_last.report(Report::Committed, cx);
    start_navigations(&mut ended_last, &[6], cx);
    end_navigation(&mut ended_last, 6, OPERATION_CANCELED, cx);
    assert_eq!(ended_last.load(), (HtmlLoadState::Loading, None));
    end_navigation(&mut ended_last, 5, 0, cx);
    assert_eq!(ended_last.load(), (HtmlLoadState::Loaded, None));
}

#[gpui_kit::test]
fn only_the_shown_documents_end_settles_a_load_a_later_navigation_abandoned(cx: &mut TestAppContext) {
    for shown_status in [0, 9] {
        let mut driven = realized(&url_overlay());
        start_navigations(&mut driven, &[5], cx);
        driven.report(Report::Committed, cx);
        start_navigations(&mut driven, &[6], cx);
        end_navigation(&mut driven, 5, shown_status, cx);
        start_navigations(&mut driven, &[7], cx);
        end_navigation(&mut driven, 6, OPERATION_CANCELED, cx);
        assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
        end_navigation(&mut driven, 7, OPERATION_CANCELED, cx);
        assert_eq!(
            driven.load(),
            (HtmlLoadState::Loaded, None),
            "shown status {shown_status}"
        );
    }
}

#[gpui_kit::test]
fn a_shown_document_that_ends_aborted_under_an_abandoned_navigation_does_not_fail_the_load(cx: &mut TestAppContext) {
    for shown_first in [true, false] {
        let mut driven = realized(&url_overlay());
        start_navigations(&mut driven, &[5], cx);
        driven.report(Report::Committed, cx);
        start_navigations(&mut driven, &[6], cx);
        if shown_first {
            end_navigation(&mut driven, 5, 9, cx);
        }
        end_navigation(&mut driven, 6, OPERATION_CANCELED, cx);
        if !shown_first {
            end_navigation(&mut driven, 5, 9, cx);
        }
        assert_eq!(
            driven.load(),
            (HtmlLoadState::Loaded, None),
            "shown first {shown_first}"
        );
    }
}

#[gpui_kit::test]
fn a_newer_navigation_that_fails_before_it_commits_keeps_its_failure_whenever_the_shown_document_ends(
    cx: &mut TestAppContext,
) {
    for shown_first in [true, false] {
        let mut driven = realized(&url_overlay());
        start_navigations(&mut driven, &[5], cx);
        driven.report(Report::Committed, cx);
        start_navigations(&mut driven, &[6], cx);
        if shown_first {
            end_navigation(&mut driven, 5, 9, cx);
        }
        end_navigation(&mut driven, 6, 13, cx);
        if !shown_first {
            end_navigation(&mut driven, 5, 9, cx);
        }
        assert_eq!(
            driven.load(),
            (HtmlLoadState::Failed, Some(error_text(13))),
            "shown first {shown_first}"
        );
    }
}

#[gpui_kit::test]
fn a_navigation_cancelled_over_a_loaded_document_settles_the_load(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    start_navigations(&mut driven, &[5], cx);
    driven.report(Report::Committed, cx);
    end_navigation(&mut driven, 5, 0, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
    start_navigations(&mut driven, &[6], cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    end_navigation(&mut driven, 6, OPERATION_CANCELED, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

#[gpui_kit::test]
fn a_refused_navigation_of_the_load_in_flight_fails_it_and_its_end_is_the_refusals(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(
        Report::Navigation {
            navigation: navigation(OUTSIDE, true, false, false, 4),
            allowed: false,
        },
        cx,
    );
    assert_eq!(
        driven.load(),
        (HtmlLoadState::Failed, Some(format!("navigation blocked: {OUTSIDE}")))
    );
    driven.report(
        Report::Completed {
            id: 4,
            success: false,
            status: 13,
            http: 0,
        },
        cx,
    );
    assert_eq!(driven.model.pending(), 0, "its end is the refusal's");
}

#[gpui_kit::test]
fn a_content_process_that_ended_fails_the_page_and_drops_its_address(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(Report::Committed, cx);
    driven.report(Report::ProcessFailed { browser: false }, cx);
    assert_eq!(
        driven.load(),
        (HtmlLoadState::Failed, Some("web content process terminated".to_owned()))
    );
    assert!(driven.page.state.borrow().shown_url.is_none());
}

#[gpui_kit::test]
fn a_browsing_page_keeps_the_address_it_committed_while_its_origin_holds(cx: &mut TestAppContext) {
    let mut source = url_overlay();
    source.flags.browse = true;
    let driven = driven(&source);
    driven.report(Report::Source(NEXT.to_owned()), cx);
    driven.report(Report::Committed, cx);
    assert_eq!(driven.page.browser_url().unwrap().as_str(), NEXT);
    let page = format!("{NEXT}#fragment");
    driven.report(Report::Source(page.clone()), cx);
    assert_eq!(driven.page.browser_url().unwrap().as_str(), page);
    driven.report(Report::Source(OUTSIDE.to_owned()), cx);
    assert_eq!(
        driven.page.browser_url().unwrap().as_str(),
        page,
        "the old document's address stands until the new one commits"
    );
}

#[gpui_kit::test]
fn window_close_asks_the_core_and_stays_asked_while_the_session_is_held(cx: &mut TestAppContext) {
    let mut driven = driven(&url_overlay());
    driven.report(Report::CloseRequested, cx);
    assert_eq!(driven.model.pending(), 1);
    cx.update(|cx| driven.show(cx));
    assert_eq!(driven.model.pending(), 2, "still asked at the model's next value");
    driven.model.drain();
    assert!(driven.model.state.core.html_overlay_slot(driven.page.id()).is_none());
}

#[gpui_kit::test]
fn a_page_sessions_close_asks_again_only_at_a_new_window_close(cx: &mut TestAppContext) {
    let source = url_overlay();
    let mut driven = realized_in(&source, Model::page_row(&source));
    driven.view.take();
    driven
        .model
        .state
        .core
        .update_settings(|s| s.confirm_close_session = Some(true));
    let asks = |model: &mut Model| {
        model.drain();
        let work = model.state.take_frontend_work();
        work.actions
            .iter()
            .filter(|(action, _)| {
                matches!(
                    action,
                    ngterm_core::app_actions::FrontendAction::ConfirmCloseSession { .. }
                )
            })
            .count()
    };
    driven.report(Report::CloseRequested, cx);
    assert_eq!(asks(&mut driven.model), 1);
    cx.update(|cx| driven.show(cx));
    assert_eq!(
        asks(&mut driven.model),
        0,
        "an apply after a cancelled alert does not ask again"
    );
    driven.report(Report::CloseRequested, cx);
    assert_eq!(asks(&mut driven.model), 1, "a new window.close() asks again");
    assert!(
        driven.model.state.core.html_overlay_slot(driven.page.id()).is_some(),
        "nothing closes before the answer"
    );
}

#[gpui_kit::test]
fn a_held_page_sessions_repeated_close_leaves_the_windows_alone(cx: &mut TestAppContext) {
    let source = url_overlay();
    let mut driven = realized_in(&source, Model::page_row(&source));
    driven.view.take();
    driven.report(Report::CloseRequested, cx);
    driven.model.drain();
    assert!(driven.model.state.core.html_overlay_slot(driven.page.id()).is_none());
    assert!(!driven.model.state.take_unchanged(), "the close is a change");
    cx.update(|cx| driven.show(cx));
    assert_eq!(driven.model.pending(), 1, "the held page asks again");
    driven.model.drain();
    assert!(
        driven.model.state.take_unchanged(),
        "a repeat that landed would show the page again, and never end"
    );
}

#[gpui_kit::test]
fn a_page_with_no_text_bridge_ignores_a_renderers_reports_and_a_refused_download(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    driven.report(Report::TextPage("{}".to_owned()), cx);
    driven.report(Report::DownloadRefused(NEXT.to_owned()), cx);
    assert!(driven.view.take().is_empty());
    assert_eq!(driven.model.pending(), 0);
}

// MARK: - reloads

#[gpui_kit::test]
fn a_reload_of_a_committed_page_reloads_and_before_a_commit_loads_the_source_again(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.view.take();
    let next = driven.reloading(HtmlReloadTarget::Current);
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert_eq!(
        driven.view.take(),
        [Call::Load("https://example.invalid/start".to_owned())]
    );
    driven.report(Report::Committed, cx);
    let next = driven.reloading(HtmlReloadTarget::Current);
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert_eq!(driven.view.take(), [Call::Reload]);
    let next = driven.reloading(HtmlReloadTarget::Original);
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert_eq!(
        driven.view.take(),
        [Call::Load("https://example.invalid/start".to_owned())]
    );
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert!(driven.view.take().is_empty(), "the same revision reloads nothing");
}

#[gpui_kit::test]
fn a_reload_after_the_engine_ended_fails_again_and_asks_nothing_of_the_web_view(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    driven.report(Report::Committed, cx);
    let ended = "the web engine ended";
    driven.page.engine_failed(ended);
    driven.model.drain();
    driven.view.take();
    assert!(
        driven
            .model
            .state
            .core
            .reload_html_overlay(driven.page.id(), HtmlReloadTarget::Current)
    );
    let next = driven.model.overlay().clone();
    cx.update(|cx| driven.page.apply(&next, true, cx));
    assert!(!driven.view.take().contains(&Call::Reload));
    assert_eq!(driven.load(), (HtmlLoadState::Failed, Some(ended.to_owned())));
}

// MARK: - the bridge and the user's input

#[gpui_kit::test]
fn a_bridge_request_is_answered_once_with_its_id(cx: &mut TestAppContext) {
    let (source, _held) = file_overlay("<p>page</p>");
    let mut driven = driven(&source);
    registry::add_page(&driven.page);
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"bridge","id":9,"body":{{"cmd":"notify","args":{{"text":"hi"}}}}}}"#);
    driven.report(Report::Message(raw), cx);
    assert!(driven.view.take().is_empty(), "the core answers on the main loop");
    driven.model.drain();
    let calls = driven.view.take();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let reply = reply_of(&calls[0]);
    assert_eq!(reply["ngterm"], "reply");
    assert_eq!(reply["id"], 9);
}

#[gpui_kit::test]
fn a_bridge_request_the_core_cannot_read_is_rejected(cx: &mut TestAppContext) {
    let (source, _held) = file_overlay("<p>page</p>");
    let mut driven = driven(&source);
    registry::add_page(&driven.page);
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"bridge","id":3,"body":"not an object"}}"#);
    driven.report(Report::Message(raw), cx);
    driven.model.drain();
    let calls = driven.view.take();
    assert!(reply_of(&calls[0])["error"].is_string(), "{calls:?}");
}

#[gpui_kit::test]
fn the_requests_of_a_document_end_with_it(cx: &mut TestAppContext) {
    type End = fn(&Page, &mut App);
    let ends: [(End, &str); 4] = [
        (|page, cx| page.report(Report::Committed, cx), "document changed"),
        (
            |page, cx| page.report(Report::ProcessFailed { browser: false }, cx),
            "document changed",
        ),
        (|page, _| page.engine_failed("it ended"), "document changed"),
        (Page::close, "page closed"),
    ];
    for (end, reason) in ends {
        let driven = driven(&url_overlay());
        registry::add_page(&driven.page);
        let asked = registry::park(driven.page.id(), 7);
        let other_page = Uuid::new_v4();
        registry::park(other_page, 8);
        cx.update(|cx| end(&driven.page, cx));
        let ended = answers(&driven);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!((&ended[0]["id"], &ended[0]["error"]), (&7.into(), &reason.into()));
        assert!(!registry::answer(asked, &ngterm_proto::Response::success()));
        assert_eq!(registry::take_requests(other_page), [8]);
    }
}

#[test]
fn a_closed_page_refuses_a_bridge_request_with_page_closed() {
    let driven = driven(&url_overlay());
    let page = Rc::clone(&driven.page);
    page.state.borrow_mut().life = Life::Released;
    page.bridge_message(5, "{}".to_owned());
    let calls = driven.view.take();
    assert_eq!(reply_of(&calls[0])["error"], "page closed");
    assert_eq!(reply_of(&calls[0])["id"], 5);
    assert_eq!(driven.model.pending(), 0);
}

#[gpui_kit::test]
fn a_replicas_request_goes_to_the_machine_that_opened_it(cx: &mut TestAppContext) {
    let source = overlay(HtmlSource::Replica {
        path: "/page.html".to_owned(),
        content: ReplicaContent::Html,
    });
    let driven = driven(&source);
    registry::add_page(&driven.page);
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"bridge","id":6,"body":{{"cmd":"notify"}}}}"#);
    driven.report(Report::Message(raw), cx);
    // the registry has no way to the core here: a relay that cannot go says so
    let calls = driven.view.take();
    assert_eq!(reply_of(&calls[0])["error"], "page closed");
}

#[gpui_kit::test]
fn a_message_that_is_not_ngterms_own_does_nothing(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    driven.report(Report::Message("{\"page\":\"own\"}".to_owned()), cx);
    assert_eq!(driven.model.pending(), 0);
    assert!(driven.view.take().is_empty());
}

#[gpui_kit::test]
fn a_click_in_a_page_reaches_the_core_as_user_activity(cx: &mut TestAppContext) {
    let mut driven = driven(&url_overlay());
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"input","click":true}}"#);
    driven.report(Report::Message(raw), cx);
    assert_eq!(driven.model.pending(), 1);
    driven.model.drain();
    assert_eq!(driven.model.pending(), 0);
    driven.page.focused();
    assert_eq!(driven.model.pending(), 1, "taking the keyboard is reported too");
    driven.model.drain();
}

#[gpui_kit::test]
fn input_for_a_page_that_left_its_slot_is_dropped(cx: &mut TestAppContext) {
    let mut driven = driven(&url_overlay());
    let nonce = nonce_of(&driven.page);
    let raw = format!(r#"{{"n":"{nonce}","k":"input","click":true}}"#);
    driven.report(Report::CloseRequested, cx);
    driven.model.drain();
    driven.report(Report::Message(raw), cx);
    driven.model.drain();
    assert!(driven.model.state.core.html_overlay_slot(driven.page.id()).is_none());
}

#[gpui_kit::test]
fn a_text_page_channel_reaches_the_web_view_only_while_the_page_is_active(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let channel: &dyn PageChannel = &*driven.page;
    assert!(channel.holds_slot());
    driven.view.answer_with(Ok(Some("42".to_owned())));
    let answer = channel.call("1 + 41".to_owned()).unwrap();
    assert_eq!(driven.view.take(), [Call::Renderer("1 + 41".to_owned())]);
    assert_eq!(answer.try_recv().unwrap(), Ok(Some("42".to_owned())));
    channel.show_document("<p>built</p>".to_owned());
    assert_eq!(driven.view.take(), [Call::Load(scheme::text_address(driven.page.id()))]);
    channel.fail("the build failed".to_owned());
    assert_eq!(driven.model.pending(), 1, "a failure is posted");
    cx.update(|cx| driven.page.close(cx));
    assert!(!channel.holds_slot());
    assert!(
        channel.call("1".to_owned()).is_none(),
        "the web view went with the page"
    );
    channel.show_document("<p>late</p>".to_owned());
    channel.fail("late".to_owned());
    assert_eq!(driven.model.pending(), 1, "a closed page reports nothing more");
    assert!(driven.view.take().is_empty());
}

// MARK: - navigation and hand-offs

#[gpui_kit::test]
fn a_history_step_needs_history_and_a_web_view(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let page = &driven.page;
    for step in [HtmlNavigation::Back, HtmlNavigation::Forward] {
        assert_eq!(page.navigate(step), Err(errors::no_history(step)));
    }
    driven.report(
        Report::History {
            back: true,
            forward: true,
        },
        cx,
    );
    page.navigate(HtmlNavigation::Back).unwrap();
    page.navigate(HtmlNavigation::Forward).unwrap();
    assert_eq!(driven.view.take(), [Call::Back, Call::Forward]);
}

#[test]
fn the_browser_hand_off_opens_what_the_page_shows_or_says_why_not() {
    let driven = driven(&url_overlay());
    driven.page.navigate(HtmlNavigation::Browser).unwrap();
    assert_eq!(driven.engine.opened(), ["https://example.invalid/start"]);
    driven.engine.no_browser();
    assert_eq!(
        driven.page.navigate(HtmlNavigation::Browser),
        Err(errors::NO_BROWSER.to_owned())
    );

    let markdown = self::driven(&overlay(HtmlSource::Markdown {
        path: "notes.md".to_owned(),
    }));
    assert_eq!(
        markdown.page.navigate(HtmlNavigation::Browser),
        Err(errors::MARKDOWN_IN_OVERLAY.to_owned())
    );
    assert!(markdown.engine.opened().is_empty());
}

#[test]
fn a_replica_is_never_handed_to_this_machine() {
    let driven = driven(&overlay(HtmlSource::Replica {
        path: "/page.html".to_owned(),
        content: ReplicaContent::Html,
    }));
    for hand_off in [HtmlNavigation::Browser, HtmlNavigation::Finder] {
        assert_eq!(driven.page.navigate(hand_off), Err(errors::REMOTE_FILE.to_owned()));
    }
    assert!(driven.engine.opened().is_empty());
}

#[test]
fn show_in_files_is_a_file_pages_and_reveals_its_file() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("page.html");
    std::fs::write(&path, "<p>page</p>").unwrap();
    let source = overlay(HtmlSource::File {
        path: path.to_string_lossy().into_owned(),
        grant_root: None,
    });
    let mut driven = driven(&source);
    driven.page.navigate(HtmlNavigation::Finder).unwrap();
    driven.model.drain();
    assert_eq!(driven.model.state.take_frontend_work().reveals, [path]);

    let url = self::driven(&url_overlay());
    assert_eq!(
        url.page.navigate(HtmlNavigation::Finder),
        Err(errors::FINDER_REQUIRES_FILE.to_owned())
    );
}

#[test]
fn the_page_zoom_goes_to_the_web_view_when_there_is_one() {
    let driven = driven(&url_overlay());
    driven.page.set_zoom(1.5);
    assert_eq!(driven.view.take(), [Call::Zoom(1.5)]);
    fake_native::install();
    let none = Page::new(
        &url_overlay(),
        None,
        colors(),
        Storage::Ephemeral,
        &crate::state::detached_poster(),
    );
    none.set_zoom(1.5);
    none.reply(1, Ok(serde_json::Value::Null));
}

// MARK: - prompts

/// A page shown in a test window, its prompts opening over it.
fn prompting<'a>(source: &HtmlOverlay, cx: &'a mut TestAppContext) -> (Driven, &'a mut VisualTestContext) {
    let cx = crate::modal::tests::host(cx);
    let driven = driven(source);
    driven.page.drawn_in(cx.update(|window, _| window.window_handle()));
    cx.update(|_, cx| driven.show(cx));
    (driven, cx)
}

fn asks(driven: &Driven, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        driven.page.report(
            Report::NewWindow {
                uri: OUTSIDE.to_owned(),
                user: true,
            },
            cx,
        );
    });
    cx.run_until_parked();
}

fn prompt_up(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx))
}

fn answer(cx: &mut VisualTestContext, label: &str) {
    cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, label, cx)));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_hand_off_asks_first_and_opens_only_what_was_approved(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&url_overlay(), cx);
    asks(&driven, cx);
    assert!(prompt_up(cx));
    let spec = cx.update(|window, cx| {
        crate::modal::front_alert(window.window_handle(), cx)
            .unwrap()
            .read(cx)
            .spec()
            .clone()
    });
    assert_eq!(spec.heading, "Open https://outside.invalid in your browser?");
    assert_eq!(spec.body, OUTSIDE);
    answer(cx, "Open");
    assert!(!prompt_up(cx));
    assert_eq!(driven.engine.opened(), [OUTSIDE]);
}

/// Only a click follows a link of a PDF file, and no script of the page reports that click.
#[gpui_kit::test]
fn a_declined_link_of_a_pdf_page_asks_again_at_the_next_click(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&pdf_source(), cx);
    for _ in 0..2 {
        asks(&driven, cx);
        assert!(prompt_up(cx));
        answer(cx, "Cancel");
    }
    assert!(driven.engine.opened().is_empty());
}

/// `WebView2` says that no user started the navigation of a link clicked in Edge's PDF viewer.
#[cfg(windows)]
#[gpui_kit::test]
fn a_link_clicked_in_a_pdf_page_asks_before_it_opens_in_the_browser(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&pdf_source(), cx);
    let link = navigation(OUTSIDE, true, false, false, 7);
    assert!(!driven.page.allows(&link), "the page stays on its file");
    let refused = Report::Navigation {
        navigation: link,
        allowed: false,
    };
    cx.update(|_, cx| driven.page.report(refused, cx));
    cx.run_until_parked();
    assert!(prompt_up(cx));
    answer(cx, "Open");
    assert_eq!(driven.engine.opened(), [OUTSIDE]);
}

/// The document on screen takes clicks until the next one commits, and a click there is no part of the load. A relative
/// link resolves beside the address of the file, where nothing is.
#[cfg(windows)]
#[gpui_kit::test]
fn a_link_clicked_in_a_pdf_page_does_not_fail_its_reload(cx: &mut TestAppContext) {
    let source = pdf_source();
    let beside = scheme::replica_address(source.id, "/pdf/chapter2.pdf").unwrap();
    for link in [OUTSIDE, "mailto:someone@outside.invalid", &beside] {
        let mut driven = driven(&source);
        driven.report(Report::Committed, cx);
        driven.page.load_original();
        let click = navigation(link, true, false, false, 7);
        assert!(!driven.page.allows(&click), "the page stays on its file: {link}");
        let refused = Report::Navigation {
            navigation: click,
            allowed: false,
        };
        driven.report(refused, cx);
        let (load, error) = driven.load();
        assert_ne!(load, HtmlLoadState::Failed, "{link}");
        assert_eq!(error, None, "{link}");
    }
}

#[gpui_kit::test]
fn a_declined_hand_off_silences_the_page_until_real_input_reaches_it(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&url_overlay(), cx);
    asks(&driven, cx);
    answer(cx, "Cancel");
    assert!(driven.engine.opened().is_empty());
    asks(&driven, cx);
    assert!(!prompt_up(cx), "a declined prompt silences the page");
    driven.page.user_input(false);
    asks(&driven, cx);
    assert!(prompt_up(cx), "real input lifts it");
    answer(cx, "Cancel");
}

#[gpui_kit::test]
fn a_hand_off_with_no_browser_changes_nothing_else(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&url_overlay(), cx);
    driven.engine.no_browser();
    asks(&driven, cx);
    answer(cx, "Open");
    assert!(!prompt_up(cx));
    assert_eq!(driven.engine.opened(), [OUTSIDE]);
}

#[gpui_kit::test]
fn a_second_request_while_a_prompt_is_up_is_dropped_and_a_page_off_screen_does_not_ask(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&url_overlay(), cx);
    asks(&driven, cx);
    let first = cx.update(|window, cx| crate::modal::front_alert(window.window_handle(), cx));
    asks(&driven, cx);
    let second = cx.update(|window, cx| crate::modal::front_alert(window.window_handle(), cx));
    assert_eq!(first, second);
    cx.update(|_, cx| driven.page.apply(&driven.overlay, false, cx));
    cx.run_until_parked();
    assert!(!prompt_up(cx), "a page going off screen withdraws its prompt");
    asks(&driven, cx);
    assert!(!prompt_up(cx), "a page out of sight asks nothing");
}

#[gpui_kit::test]
fn a_new_window_nobody_clicked_is_not_offered_and_a_page_never_drawn_cannot_ask(cx: &mut TestAppContext) {
    let (driven, cx) = prompting(&url_overlay(), cx);
    cx.update(|_, cx| {
        driven.page.report(
            Report::NewWindow {
                uri: OUTSIDE.to_owned(),
                user: false,
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert!(!prompt_up(cx), "a script's window.open is not offered");

    let never_drawn = self::driven(&url_overlay());
    cx.update(|_, cx| never_drawn.show(cx));
    asks(&never_drawn, cx);
    assert!(!prompt_up(cx));
}

#[gpui_kit::test]
fn a_refused_click_on_a_shown_page_is_offered_and_the_shown_document_stays(cx: &mut TestAppContext) {
    let (mut driven, cx) = prompting(&url_overlay(), cx);
    cx.update(|_, cx| {
        driven.page.report(Report::Committed, cx);
        driven.page.report(
            Report::Completed {
                id: 1,
                success: true,
                status: 0,
                http: 200,
            },
            cx,
        );
    });
    assert_eq!(driven.load().0, HtmlLoadState::Loaded);
    cx.update(|_, cx| {
        driven.page.report(
            Report::Navigation {
                navigation: navigation(OUTSIDE, true, true, false, 8),
                allowed: false,
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(driven.load().0, HtmlLoadState::Loaded);
    assert!(prompt_up(cx));
    answer(cx, "Cancel");
}

#[gpui_kit::test]
fn closing_a_page_withdraws_its_prompt_and_releases_its_element(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (element, cx) = mounted(&driven, cx);
    driven.page.drawn_in(cx.update(|window, _| window.window_handle()));
    cx.update(|_, cx| driven.show(cx));
    asks(&driven, cx);
    assert!(prompt_up(cx));
    cx.update(gpui_kit::Window::blur);
    cx.run_until_parked();
    assert!(!driven.page.laid_out.get().focused);
    cx.update(|_, cx| driven.page.close(cx));
    cx.run_until_parked();
    assert!(!prompt_up(cx), "the prompt goes with the page");
    focus_element(&element, cx);
    assert!(
        !driven.page.laid_out.get().focused,
        "the released element ignores focus even while the page is held"
    );
    assert!(!driven.page.active() && driven.page.native().is_none());
    assert!(!driven.view.dropped(), "the pump buries the web view");
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_key_the_app_takes_from_a_page_goes_through_the_keymap(cx: &mut TestAppContext) {
    use gpui_kit::Keystroke;

    let driven = driven(&url_overlay());
    let keystroke = Keystroke::parse("ctrl-a").unwrap();
    // before a window: nowhere to dispatch it
    cx.update(|cx| driven.page.report(Report::Key(keystroke.clone(), 0, false), cx));
    assert!(!crate::keymap_dispatch::sequence_is_live());
    let (keymap, _) = ngterm_core::keymap::parse_keymap(
        "command \"g\" ctrl+a>ctrl+g true\n",
        &ngterm_core::keymap::linux_defaults(),
    );
    crate::keymap_dispatch::load_keymap(&keymap);
    let (_element, cx) = mounted(&driven, cx);
    cx.update(|window, cx| {
        crate::keymap_dispatch::init(cx);
        crate::keymap_dispatch::register_window(
            window.window_handle(),
            crate::keymap_dispatch::KeyOrigin::Window(Uuid::new_v4()),
        );
    });
    cx.cx
        .update(|cx| driven.page.report(Report::Key(keystroke, 0, false), cx));
    cx.run_until_parked();
    assert!(crate::keymap_dispatch::sequence_is_live(), "the leader is half typed");
}

/// A half-typed `ctrl+a>ctrl+g`, its tail's report asked about and queued.
#[cfg(windows)]
fn leader_tail_queued() -> gpui_kit::Keystroke {
    let (keymap, _) = ngterm_core::keymap::parse_keymap(
        "command \"g\" ctrl+a>ctrl+g true\n",
        &ngterm_core::keymap::linux_defaults(),
    );
    crate::keymap_dispatch::load_keymap(&keymap);
    assert_eq!(crate::keymap_dispatch::press_dispatched("ctrl-a"), Some(false));
    let tail = gpui_kit::Keystroke::parse("ctrl-g").unwrap();
    assert!(crate::keymap_dispatch::takes(&crate::keymap_dispatch::page_stroke(
        &tail, 0, false
    )));
    tail
}

/// Whether the page would keep `ctrl-x`, which ends a live sequence.
#[cfg(windows)]
fn page_keeps_ctrl_x() -> bool {
    let kept = gpui_kit::Keystroke::parse("ctrl-x").unwrap();
    !crate::keymap_dispatch::takes(&crate::keymap_dispatch::page_stroke(&kept, 0, false))
}

/// A report with no window to go to leaves the queue, so a press the page keeps next ends the leader at once.
#[cfg(windows)]
#[gpui_kit::test]
fn a_key_report_with_no_window_leaves_the_queue(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let tail = leader_tail_queued();
    cx.update(|cx| driven.page.report(Report::Key(tail, 0, false), cx));
    assert!(page_keeps_ctrl_x());
    assert!(!crate::keymap_dispatch::sequence_is_live());
}

/// A mounted page can outlive its window: a report the closed window refuses must leave the queue too.
#[cfg(windows)]
#[gpui_kit::test]
fn a_key_report_with_a_closed_window_leaves_the_queue(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (_element, visual) = mounted(&driven, cx);
    let window = visual.update(|window, _| window.window_handle());
    visual.update(|window, _| window.remove_window());
    let tail = leader_tail_queued();
    cx.update(|cx| {
        assert!(window.update(cx, |_, _, _| ()).is_err(), "the handle is stale");
        driven.page.report(Report::Key(tail, 0, false), cx);
    });
    assert!(page_keeps_ctrl_x());
    assert!(!crate::keymap_dispatch::sequence_is_live());
}

/// The page's script's report of a key it stopped: its virtual key, Shift, autorepeat and the key's names. Its
/// timestamp is in the future so millisecond rounding cannot put the press before the monitor's last one.
#[cfg(windows)]
fn stopped_key(page: &Page, virtual_key: u32, shift: bool, repeat: bool, names: (&str, &str)) -> Report {
    let nonce = page.nonce.split_once(':').unwrap().0;
    let at = (std::time::SystemTime::now() + std::time::Duration::from_secs(1))
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let (key, code) = names;
    Report::Message(format!(
        r#"{{"n":"{nonce}","k":"key","vk":{virtual_key},"shift":{shift},"repeat":{repeat},"key":"{key}","code":"{code}","at":{at}}}"#
    ))
}

/// `driven`'s page in a window under the key monitor, `keymap` loaded and `pressed` dispatched from the page.
#[cfg(windows)]
fn under_monitor<'a>(
    driven: &Driven,
    cx: &'a mut TestAppContext,
    keymap: &str,
    pressed: &[&str],
) -> &'a mut VisualTestContext {
    let (keymap, _) = ngterm_core::keymap::parse_keymap(keymap, &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    let (_element, cx) = mounted(driven, cx);
    cx.update(|window, cx| {
        crate::keymap_dispatch::init(cx);
        crate::keymap_dispatch::register_window(
            window.window_handle(),
            crate::keymap_dispatch::KeyOrigin::Window(Uuid::new_v4()),
        );
    });
    for key in pressed {
        assert!(crate::keymap_dispatch::press_dispatched(key).is_some(), "{key}");
    }
    cx
}

/// Upstream's monitor sees every press in a page: a leader's tail that types (a letter, Enter, Backspace) fires it, and
/// its press never reaches the page. `AcceleratorKeyPressed` reports none of these, so it is the page's script that
/// stops them.
#[cfg(windows)]
#[gpui_kit::test]
fn a_leaders_typing_tail_stopped_by_the_pages_script_fires_it(cx: &mut TestAppContext) {
    for (shortcut, virtual_key, key, code) in [
        ("g", 0x47, "g", "KeyG"),
        ("return", 0x0D, "Enter", "Enter"),
        ("delete", 0x08, "Backspace", "Backspace"),
    ] {
        let driven = driven(&url_overlay());
        let visual = under_monitor(
            &driven,
            cx,
            &format!("command \"t\" ctrl+a>{shortcut} true\n"),
            &["ctrl-a"],
        );
        crate::keymap_dispatch::take_fired();
        driven.view.take();
        let report = stopped_key(&driven.page, virtual_key, false, false, (key, code));
        visual.cx.update(|cx| driven.page.report(report, cx));
        visual.run_until_parked();
        assert_eq!(crate::keymap_dispatch::take_fired().len(), 1, "{shortcut} fires");
        assert!(
            !driven
                .view
                .take()
                .iter()
                .any(|call| matches!(call, Call::Redelivered(_))),
            "{shortcut} stays off the page"
        );
        assert!(
            !crate::keymap_dispatch::sequence_is_live(),
            "{shortcut} ends the leader"
        );
    }
}

/// What the page's script was last told of a live sequence's keys, of the calls since the last take.
#[cfg(windows)]
fn told_keys(view: &Probe) -> Vec<Vec<u32>> {
    view.take()
        .into_iter()
        .filter_map(|call| match call {
            Call::Post(json) => {
                let message: serde_json::Value = serde_json::from_str(&json).unwrap();
                (message["ngterm"] == "keys").then(|| {
                    message["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|key| u32::try_from(key.as_u64().unwrap()).unwrap())
                        .collect()
                })
            }
            _ => None,
        })
        .collect()
}

/// A press of `key` the page's accelerator reports, as `wire_keys` hands it over.
#[cfg(windows)]
fn accelerator_key(driven: &Driven, visual: &mut VisualTestContext, key: &str) {
    let keystroke = crate::parse_keystroke(key);
    assert!(crate::keymap_dispatch::takes(&crate::keymap_dispatch::page_stroke(
        &keystroke, 0, false
    )));
    visual
        .cx
        .update(|cx| driven.page.report(Report::Key(keystroke, 0, false), cx));
    visual.run_until_parked();
}

/// The host tells the script when a leader arms and when it ends, and which keys its next chord can be.
#[cfg(windows)]
#[gpui_kit::test]
fn the_script_hears_of_a_live_leader_and_of_its_end(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let visual = under_monitor(
        &driven,
        cx,
        "command \"g\" ctrl+a>g true\ncommand \"h\" ctrl+a>shift+h true\n",
        &[],
    );
    driven.view.take();
    accelerator_key(&driven, visual, "ctrl-a");
    assert_eq!(
        told_keys(&driven.view),
        vec![vec![0x47, 0x48 | 0x100]],
        "the leader's plain tails"
    );
    let report = stopped_key(&driven.page, 0x47, false, false, ("g", "KeyG"));
    visual.cx.update(|cx| driven.page.report(report, cx));
    visual.run_until_parked();
    assert_eq!(told_keys(&driven.view), vec![Vec::<u32>::new()], "the leader ended");
    crate::keymap_dispatch::take_fired();
    // and with no sequence live, a key and a report say nothing to the script
    accelerator_key(&driven, visual, "ctrl-shift-t");
    driven.report(
        Report::Message(format!(
            r#"{{"n":"{}","k":"input","click":false}}"#,
            driven.page.nonce.split_once(':').unwrap().0
        )),
        &mut visual.cx,
    );
    assert_eq!(told_keys(&driven.view), Vec::<Vec<u32>>::new(), "nothing is live");
}

/// A leader armed outside the page tells the script its tails as soon as the page gains focus, even before mount.
#[cfg(windows)]
#[gpui_kit::test]
fn a_leader_begun_outside_the_page_goes_on_when_it_takes_focus(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let (keymap, _) =
        ngterm_core::keymap::parse_keymap("command \"g\" ctrl+a>g true\n", &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    assert_eq!(crate::keymap_dispatch::press_dispatched("ctrl-a"), Some(false));
    driven.report(Report::Focus(false), cx);
    assert!(told_keys(&driven.view).is_empty());
    driven.report(Report::Focus(true), cx);
    assert_eq!(told_keys(&driven.view), vec![vec![0x47]]);
}

/// Ownership of a script-stopped keypad Enter follows the physical key when focus moves to a terminal.
#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_key_keeps_its_physical_identity(cx: &mut TestAppContext) {
    use crate::terminal::input::{self, KeyStroke, NativeKey, Source};

    for (code, expected, other) in [
        ("Enter", "Enter", "NumpadEnter"),
        ("NumpadEnter", "NumpadEnter", "Enter"),
        ("", "Enter", "NumpadEnter"),
    ] {
        crate::keymap_dispatch::forget_keys();
        let driven = driven(&url_overlay());
        let visual = under_monitor(&driven, cx, "command \"enter\" ctrl+a>return true\n", &["ctrl-a"]);
        let report = stopped_key(&driven.page, 0x0D, false, false, ("Enter", code));
        visual.cx.update(|cx| driven.page.report(report, cx));
        visual.run_until_parked();
        assert_eq!(crate::keymap_dispatch::take_fired().len(), 1);
        let keystroke = gpui_kit::Keystroke::parse("enter").unwrap();
        let held = |code| {
            KeyStroke::new(
                &keystroke,
                &Source::Native(NativeKey {
                    keycode: input::xkb_keycode(code).unwrap(),
                    repeat: true,
                    ..NativeKey::default()
                }),
                false,
            )
        };
        assert!(crate::keymap_dispatch::takes(&held(expected)), "{code} is still owned");
        crate::keymap_dispatch::page_report_dropped();
        assert!(
            !crate::keymap_dispatch::takes(&held(other)),
            "the other Enter is not owned"
        );
    }
}

/// A leader whose tails are all chords has nothing for the script to stop: `AcceleratorKeyPressed` reports those.
#[cfg(windows)]
#[gpui_kit::test]
fn a_leader_of_chords_only_leaves_the_script_doing_nothing(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let visual = under_monitor(&driven, cx, "command \"g\" ctrl+a>ctrl+g true\n", &[]);
    driven.view.take();
    accelerator_key(&driven, visual, "ctrl-a");
    assert!(crate::keymap_dispatch::sequence_is_live());
    assert_eq!(told_keys(&driven.view), Vec::<Vec<u32>>::new());
}

/// A key the script stopped on stale word (the sequence ended first) goes back to the page, so no key is ever lost; a
/// key the live sequence does not take is the same, and it ends the sequence, as any key the page keeps does.
#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_key_the_keymap_does_not_take_goes_back_to_the_page(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let visual = under_monitor(&driven, cx, "command \"g\" ctrl+a>g true\n", &["ctrl-a"]);
    driven.view.take();
    let redelivered = |view: &Probe| -> usize {
        view.take()
            .iter()
            .filter(|call| matches!(call, Call::Redelivered(events) if events.len() == 2))
            .count()
    };
    let report = stopped_key(&driven.page, 0x58, false, false, ("x", "KeyX"));
    visual.cx.update(|cx| driven.page.report(report, cx));
    assert_eq!(redelivered(&driven.view), 1, "x matches nothing");
    assert!(!crate::keymap_dispatch::sequence_is_live(), "and ends the leader");
    let report = stopped_key(&driven.page, 0x47, false, false, ("g", "KeyG"));
    visual.cx.update(|cx| driven.page.report(report, cx));
    assert_eq!(redelivered(&driven.view), 1, "the leader was already gone");
    assert!(crate::keymap_dispatch::take_fired().is_empty(), "nothing fired");
}

/// With no window to dispatch into, a stopped key still goes back to the page.
#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_key_with_no_window_goes_back_to_the_page(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let report = stopped_key(&driven.page, 0x47, false, false, ("g", "KeyG"));
    cx.update(|cx| driven.page.report(report, cx));
    assert!(matches!(driven.view.take().as_slice(), [Call::Redelivered(events)] if events[0]["text"] == "g"));
}

/// `driven`'s script stopped key `g`, pressed or autorepeating, and the report has acted.
#[cfg(windows)]
fn stopped_g(driven: &Driven, repeat: bool, visual: &mut VisualTestContext) {
    let report = stopped_key(&driven.page, 0x47, false, repeat, ("g", "KeyG"));
    visual.cx.update(|cx| driven.page.report(report, cx));
    visual.run_until_parked();
}

/// A leader's held tail fires once, and its autorepeats stay the keymap's without firing or going back to the page.
#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_tails_autorepeat_fires_nothing_and_stays_the_keymaps(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let visual = under_monitor(&driven, cx, "command \"g\" ctrl+a>g true\n", &["ctrl-a"]);
    crate::keymap_dispatch::take_fired();
    driven.view.take();
    stopped_g(&driven, false, visual);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 1);
    stopped_g(&driven, true, visual);
    assert!(
        crate::keymap_dispatch::take_fired().is_empty(),
        "the autorepeat fires nothing"
    );
    assert!(
        !driven
            .view
            .take()
            .iter()
            .any(|call| matches!(call, Call::Redelivered(_))),
        "and is not given back"
    );
}

/// A `--repeat` tail's autorepeat fires again, the window staying open, and the script keeps stopping it.
#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_repeat_tails_autorepeat_fires_again(cx: &mut TestAppContext) {
    let driven = driven(&url_overlay());
    let visual = under_monitor(&driven, cx, "command \"g\" ctrl+a>g --repeat true\n", &["ctrl-a"]);
    crate::keymap_dispatch::take_fired();
    driven.view.take();
    stopped_g(&driven, false, visual);
    assert_eq!(crate::keymap_dispatch::take_fired().len(), 1);
    stopped_g(&driven, true, visual);
    assert_eq!(
        crate::keymap_dispatch::take_fired().len(),
        1,
        "a live tail's autorepeat fires again"
    );
    assert!(crate::keymap_dispatch::sequence_is_live(), "the window stays open");
    assert_eq!(
        told_keys(&driven.view).last().unwrap(),
        &vec![0x47],
        "the script is told the tail"
    );
}

#[test]
fn every_navigation_error_names_its_reason() {
    for (status, reason) in [
        (1, "the server's certificate names another host"),
        (2, "the server's certificate has expired"),
        (3, "the client's certificate has errors"),
        (4, "the server's certificate has been revoked"),
        (5, "the server's certificate is invalid"),
        (6, "the server could not be reached"),
        (7, "the request timed out"),
        (8, "the server returned an invalid response"),
        (9, "the connection was aborted"),
        (10, "the connection was reset"),
        (11, "the internet connection was lost"),
        (15, "the redirect failed"),
        (16, "an unexpected error occurred"),
        (17, "the server requires authentication"),
        (18, "the proxy requires authentication"),
    ] {
        assert_eq!(error_text(status), reason);
    }
}

#[gpui_kit::test]
fn an_abandoned_navigation_over_a_crashed_renderer_does_not_settle_on_the_lost_documents_end(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    start_navigations(&mut driven, &[5], cx);
    driven.report(Report::Committed, cx);
    end_navigation(&mut driven, 5, 0, cx);
    driven.report(Report::ProcessFailed { browser: false }, cx);
    start_navigations(&mut driven, &[6], cx);
    end_navigation(&mut driven, 6, OPERATION_CANCELED, cx);
    assert_ne!(driven.load().0, HtmlLoadState::Loaded);
}

#[gpui_kit::test]
fn a_replaced_navigation_that_never_showed_ends_nothing_after_the_latest_is_abandoned(cx: &mut TestAppContext) {
    let mut driven = realized(&url_overlay());
    start_navigations(&mut driven, &[5], cx);
    driven.report(Report::Committed, cx);
    start_navigations(&mut driven, &[6, 7], cx);
    end_navigation(&mut driven, 7, OPERATION_CANCELED, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    end_navigation(&mut driven, 6, 9, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loading, None));
    end_navigation(&mut driven, 5, 0, cx);
    assert_eq!(driven.load(), (HtmlLoadState::Loaded, None));
}

fn accepting() -> HtmlOverlay {
    let mut page = overlay(HtmlSource::File {
        path: "/not-read.html".to_owned(),
        grant_root: None,
    });
    page.flags.javascript = true;
    page.flags.accept_files = true;
    page
}

/// The page's script asks for its next files with request `id`.
fn waits(driven: &Driven, id: u64, cx: &mut TestAppContext) {
    let raw = serde_json::json!({"n": nonce_of(&driven.page), "k": "files", "id": id});
    driven.report(Report::Message(raw.to_string()), cx);
}

fn answers(driven: &Driven) -> Vec<serde_json::Value> {
    let calls = driven.view.take();
    let posts = calls.iter().filter(|call| matches!(call, Call::Post(_)));
    posts.map(reply_of).collect()
}

fn dropped(path: &str) -> Report {
    Report::Drop {
        paths: vec![path.into()],
        image: None,
        x: 30,
        y: 20,
    }
}

#[gpui_kit::test]
fn a_file_dropped_on_an_accepting_page_answers_its_wait(cx: &mut TestAppContext) {
    let driven = driven(&accepting());
    waits(&driven, 5, cx);
    driven.report(dropped("/tmp/a b.txt"), cx);
    cx.run_until_parked();
    let answers = answers(&driven);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["id"], 5);
    assert_eq!(
        answers[0]["result"],
        serde_json::json!({"paths": ["/tmp/a b.txt"], "kind": "drop", "x": 30.0, "y": 20.0})
    );
}

#[gpui_kit::test]
fn a_pasted_file_answers_the_wait_and_a_new_document_ends_it(cx: &mut TestAppContext) {
    let driven = driven(&accepting());
    let paths = gpui_kit::ExternalPaths(vec!["/tmp/a.txt".into()].into());
    cx.write_to_clipboard(gpui_kit::ClipboardItem {
        entries: vec![gpui_kit::ClipboardEntry::ExternalPaths(paths)],
    });
    waits(&driven, 5, cx);
    let paste = serde_json::json!({"n": nonce_of(&driven.page), "k": "paste"});
    driven.report(Report::Message(paste.to_string()), cx);
    cx.run_until_parked();
    let pasted = answers(&driven);
    assert_eq!(
        pasted[0]["result"],
        serde_json::json!({"paths": ["/tmp/a.txt"], "kind": "paste"})
    );
    waits(&driven, 6, cx);
    driven.report(Report::Committed, cx);
    let ended = answers(&driven);
    assert_eq!(
        (&ended[0]["id"], &ended[0]["error"]),
        (&6.into(), &"document changed".into())
    );
}

#[gpui_kit::test]
fn an_ordinary_page_hears_of_no_file(cx: &mut TestAppContext) {
    let mut page = accepting();
    page.flags.accept_files = false;
    let driven = driven(&page);
    waits(&driven, 5, cx);
    assert_eq!(answers(&driven)[0]["error"], "page closed");
    driven.report(dropped("/tmp/a.txt"), cx);
    cx.run_until_parked();
    assert!(answers(&driven).is_empty());
}

#[test]
fn every_page_runs_one_guard_and_an_accepting_pages_reports_its_pastes() {
    for (overlay, reports) in [(accepting(), true), (url_overlay(), false)] {
        let scripts = realized(&overlay).page.scripts().concat();
        assert_eq!(scripts.matches(bridge::GUARD_SCRIPT).count(), 1);
        assert_eq!(scripts.contains("acceptPastes(() => send('paste', '')"), reports);
    }
}
