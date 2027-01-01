use std::sync::Arc;

use ngterm_core::html::{documents, log_tail};
use serde_json::json;

use super::*;
use crate::pages::records::PageScript;

const ORIGIN: &str = "00000000-0000-0000-0000-0000000000E1";
const LOG: &str = "/var/log/app.log";

fn request(source: &Value) -> PresentationPage {
    let page = json!({
        "page": ORIGIN, "token": "t", "source": source, "identity": "named", "chromeless": false, "javascript": false,
        "navigation": true, "browse": false, "persistent": false, "follow": false, "offer": 3,
    });
    serde_json::from_value(page).unwrap()
}

fn place(row: bool) -> Place {
    Place {
        machine_id: "m1".to_owned(),
        session_id: "S1".to_owned(),
        pane_id: None,
        row,
    }
}

fn made(request: &PresentationPage, row: bool) -> Page {
    let app = RemotePeer::Ngterm;
    let mut page = Page::new(request, place(row), app, &PageTheme::default(), None).unwrap();
    page.read_logs_with(Arc::new(|_, _, _| Ok(None)));
    page
}

fn page(source: &Value) -> Page {
    made(&request(source), false)
}

fn url_page() -> Page {
    page(&json!({"url": {"_0": "https://example.com/a"}}))
}

fn commands(page: &mut Page) -> Vec<PageCommand> {
    let commands = page.take_effects().into_iter().filter_map(|effect| match effect {
        Effect::Command(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

fn shown(address: &str, title: Option<&str>, history: (bool, bool)) -> PageReport {
    PageReport::Shown {
        address: Some(address.to_owned()),
        title: title.map(str::to_owned),
        can_go_back: history.0,
        can_go_forward: history.1,
    }
}

fn loads(page: &mut Page, address: &str) {
    page.report(PageReport::Started);
    page.report(shown(address, None, (false, false)));
    page.report(PageReport::Committed);
    page.report(PageReport::Finished);
}

fn command(seq: i64, action: &str, fields: Value) -> PresentationPageCommand {
    let mut command = json!({"page": ORIGIN, "seq": seq, "action": action});
    let Value::Object(fields) = fields else { panic!() };
    command.as_object_mut().unwrap().extend(fields);
    serde_json::from_value(command).unwrap()
}

/// The outcomes of the text actions answered, and what else the page wants run in the renderer.
fn answers(page: &mut Page) -> (Vec<PresentationPageResult>, Vec<(u64, String)>) {
    let (mut results, mut calls) = (Vec::new(), Vec::new());
    for effect in page.take_effects() {
        match effect {
            Effect::Answer(result) => results.push(result),
            Effect::Command(PageCommand::Run { call, script }) => calls.push((call, script)),
            _ => {}
        }
    }
    (results, calls)
}

/// A text page of `text` whose renderer runs.
fn text_page(text: &str) -> Page {
    text_page_at("/src/a.txt", text)
}

fn text_page_at(source: &str, text: &str) -> Page {
    let mut page = page(&json!({"text": {"path": source}}));
    page.load_original();
    let build = page.take_effects().into_iter().find_map(|effect| match effect {
        Effect::ReadText { build, path } => {
            assert_eq!(path, source);
            Some(build)
        }
        _ => None,
    });
    page.text_read(build.unwrap(), Ok(text.to_owned()));
    assert!(matches!(commands(&mut page).as_slice(), [PageCommand::Show { html }] if html.contains(text)));
    loads(&mut page, "about:blank");
    page.report(posted(&json!({"ready": true, "load": 1})));
    commands(&mut page);
    page
}

fn posted(body: &Value) -> PageReport {
    PageReport::Posted { body: body.to_string() }
}

fn document() -> Page {
    page(&json!({"document": {"path": "/a.html"}}))
}

#[test]
fn each_kind_of_page_loads_its_own_way() {
    let mut page = url_page();
    page.load_original();
    assert_eq!(
        commands(&mut page),
        [PageCommand::Load {
            address: "https://example.com/a".to_owned()
        }]
    );
    let mut html = self::page(&json!({"file": {"path": "/srv/a b.html"}}));
    html.load_original();
    let expected = format!("ngterm-page://{}/srv/a%20b.html", html.id());
    assert_eq!(commands(&mut html), [PageCommand::Load { address: expected }]);
    let mut document = document();
    document.load_original();
    let address = text_uri(document.id());
    assert_eq!(commands(&mut document), [PageCommand::Load { address }]);
    for source in [
        json!({"markdown": {"path": "/a.md"}}),
        json!({"image": {"path": "/a.png", "width": 4, "height": 3}}),
        json!({"pdf": {"path": "/a.pdf"}}),
    ] {
        let mut page = self::page(&source);
        page.load_original();
        assert!(matches!(
            page.take_effects().as_slice(),
            [Effect::BuildDocument { load: 1, .. }]
        ));
    }
}

#[test]
fn a_page_id_or_address_that_is_none_is_refused() {
    let theme = PageTheme::default();
    let mut bad = request(&json!({"url": {"_0": "https://example.com/"}}));
    bad.page = "nope".to_owned();
    let new = |request: &PresentationPage| Page::new(request, place(false), RemotePeer::Ngterm, &theme, None);
    assert_eq!(new(&bad).err().as_deref(), Some(INVALID_PAGE));
    assert!(new(&request(&json!({"url": {"_0": "javascript:alert(1)"}}))).is_err());
}

/// The scripts that `page` is made with, and those it gets with new colors.
fn scripts(request: &PresentationPage, app: RemotePeer) -> [String; 2] {
    let mut page = Page::new(request, place(false), app, &PageTheme::default(), None).unwrap();
    let joined = |scripts: Vec<PageScript>| scripts.into_iter().map(|script| script.source).collect();
    let made = joined(page.setup().scripts);
    page.set_theme(&PageTheme {
        background: "#123456".to_owned(),
        ..PageTheme::default()
    });
    let installed = commands(&mut page).into_iter().find_map(|command| match command {
        PageCommand::Install { scripts } => Some(joined(scripts)),
        _ => None,
    });
    [made, installed.unwrap()]
}

#[test]
fn a_page_finds_the_names_of_the_app_that_opened_it_and_no_other() {
    let mut scripted = request(&json!({"file": {"path": "/srv/a.html"}}));
    scripted.javascript = true;
    for (app, other) in [(RemotePeer::Ngterm, "agterm"), (RemotePeer::Agterm, "ngterm")] {
        let own = app.name();
        for scripts in scripts(&scripted, app) {
            for name in ["window, 'APP'", "'data-APP'", "--APP-background"] {
                assert!(scripts.contains(&name.replace("APP", own)), "{own}: {name}");
                assert!(!scripts.contains(&name.replace("APP", other)), "{own}: {name}");
            }
        }
    }
}

#[test]
fn a_document_that_the_app_builds_keeps_the_names_its_template_reads() {
    let markdown = request(&json!({"markdown": {"path": "/srv/a.md"}}));
    for scripts in scripts(&markdown, RemotePeer::Agterm) {
        assert!(scripts.contains("--ngterm-background") && !scripts.contains("--agterm-background"));
    }
}

#[test]
fn a_built_picture_and_pdf_are_served_to_their_page_once() {
    let file = || StagedFile {
        mime_type: "image/png".to_owned(),
        bytes: vec![7],
    };
    let mut page = page(&json!({"image": {"path": "/a.png", "width": 4, "height": 3}}));
    page.load_original();
    page.take_effects();
    page.built(1, Ok(Built::Picture(file())));
    let staged = format!("ngterm-page://{}/image/1", page.id());
    assert!(matches!(commands(&mut page).as_slice(), [PageCommand::Show { html }] if html.contains(&staged)));
    let served = page.resource(&staged);
    assert!(matches!(served, Ok(Resource::Ready(file)) if file.bytes == [7]));
    assert!(page.resource(&staged).is_err());

    let mut pdf = self::page(&json!({"pdf": {"path": "/a.pdf"}}));
    pdf.load_original();
    pdf.take_effects();
    pdf.built(1, Ok(Built::Pdf(file())));
    let staged = format!("ngterm-page://{}/pdf/1", pdf.id());
    assert_eq!(
        commands(&mut pdf),
        [PageCommand::Load {
            address: staged.clone()
        }]
    );
    loads(&mut pdf, &staged);
    pdf.report(shown(&staged, Some("1"), (false, false)));
    assert_ne!(
        pdf.record().title.as_deref(),
        Some("1"),
        "the staged address is no title"
    );
}

#[test]
fn a_build_of_an_earlier_load_changes_nothing() {
    let mut page = page(&json!({"markdown": {"path": "/a.md"}}));
    page.load_original();
    page.reload(HtmlReloadTarget::Original);
    page.take_effects();
    page.built(1, Err("late".to_owned()));
    assert_eq!(page.record().load, PageLoad::Loading);
    page.built(2, Err("unreadable markdown file: /a.md".to_owned()));
    assert_eq!(
        page.record().load,
        PageLoad::Failed {
            reason: "unreadable markdown file: /a.md".to_owned()
        }
    );
}

#[test]
fn a_page_reads_only_its_own_files() {
    let mut page = page(&json!({"file": {"path": "/srv/index.html"}}));
    let own = |path: &str, page: &Page| format!("ngterm-page://{}{path}", page.id());
    let style = own("/srv/a.css", &page);
    assert_eq!(page.resource(&style), Ok(Resource::File("/srv/a.css".to_owned())));
    let refused = Err(viewer::NOT_THIS_PAGE.to_owned());
    assert_eq!(page.resource("file:///srv/a.css"), refused);
    assert_eq!(
        page.resource(&format!("ngterm-page://{}/srv/a.css", Uuid::nil())),
        refused
    );
    let mut url = url_page();
    let address = own("/srv/a.css", &url);
    assert_eq!(url.resource(&address), refused);
    let mut document = self::page(&json!({"document": {"path": "/srv/a.html"}}));
    let address = own("/srv/a.html", &document);
    assert_eq!(document.resource(&address), refused);
}

#[test]
fn a_page_of_an_html_files_text_loads_itself() {
    let mut page = document();
    page.load_original();
    commands(&mut page);
    let own = text_uri(page.id());
    for address in [own.clone(), format!("{own}?a=b"), own.clone()] {
        let decided = page.navigation(&address, PageTarget::MainFrame, false);
        assert_eq!(decided, PageNavigation::Allow, "{address}");
        let read = page.resource(&address);
        assert!(matches!(read, Ok(Resource::Text(_))), "{address}: {read:?}");
        loads(&mut page, &address);
        assert_eq!(page.record().load, PageLoad::Loaded);
    }
    let state = page.state();
    assert!(
        !format!("{state:?}").contains("ngterm-text"),
        "its machine hears no such address: {state:?}"
    );

    page.report(PageReport::Started);
    page.report(PageReport::Failed {
        reason: "no such file".to_owned(),
    });
    let reason = "no such file".to_owned();
    assert_eq!(page.record().load, PageLoad::Failed { reason });
}

#[test]
fn a_text_address_is_the_main_frames_of_its_own_page_alone() {
    let mut page = document();
    let own = text_uri(page.id());
    let other = text_uri(document().id());
    for (address, target, clicked) in [
        (&other, PageTarget::MainFrame, false),
        (&other, PageTarget::MainFrame, true),
        (&format!("{own}b.html"), PageTarget::MainFrame, true),
        (&own, PageTarget::Subframe, false),
        (&own, PageTarget::NewWindow, true),
    ] {
        let decided = page.navigation(address, target, clicked);
        assert_eq!(decided, PageNavigation::Refuse, "{address} {target:?}");
    }
    let refused = Err(viewer::NOT_THIS_PAGE.to_owned());
    assert_eq!(page.resource(&other), refused);
    assert_eq!(page.resource(&format!("{own}b.html")), refused);
    for source in [
        json!({"markdown": {"path": "/a.md"}}),
        json!({"text": {"path": "/a.txt"}}),
        json!({"file": {"path": "/srv/index.html"}}),
        json!({"url": {"_0": "https://example.com/a"}}),
    ] {
        let mut page = self::page(&source);
        let own = text_uri(page.id());
        let decided = page.navigation(&own, PageTarget::MainFrame, false);
        assert_eq!(decided, PageNavigation::Refuse, "{source}");
        assert_eq!(page.resource(&own), refused, "{source}");
    }
}

#[test]
fn a_page_of_markdown_links_reads_only_inside_its_grant() {
    let mut request = request(&json!({"markdown": {"path": "/docs/README.md"}}));
    request.markdown_links = serde_json::from_value(json!({"path": "/docs/README.md", "root": "/docs"})).unwrap();
    assert!(request.markdown_links.is_some());
    let mut page = made(&request, false);
    page.load_original();
    let loaded = commands(&mut page);
    let [PageCommand::Load { address }] = loaded.as_slice() else {
        panic!("{loaded:?}")
    };
    assert_eq!(
        page.resource(address),
        Ok(Resource::Linked("/docs/README.md".to_owned()))
    );
    let own = |path: &str| format!("ngterm-page://{}{path}", page.id());
    let (guide, outside, picture) = (own("/docs/guide.md"), own("/etc/a.md"), own("/docs/key.pem"));
    assert_eq!(page.resource(&guide), Ok(Resource::Linked("/docs/guide.md".to_owned())));
    assert!(page.resource(&outside).is_err());
    assert!(page.resource(&picture).is_err());

    loads(&mut page, &guide);
    page.report(PageReport::Started);
    assert_eq!(page.record().load, PageLoad::Loading);
    page.report(PageReport::Failed {
        reason: "gone".to_owned(),
    });
    assert_eq!(
        page.record().load,
        PageLoad::Loaded,
        "the file it was followed from stays"
    );
}

#[test]
fn navigation_follows_the_desktops_rules() {
    let mut page = url_page();
    let allow = PageNavigation::Allow;
    let main = PageTarget::MainFrame;
    assert_eq!(page.navigation("https://example.com/b", main, false), allow);
    let offer = |address: &str| PageNavigation::Offer {
        address: address.to_owned(),
    };
    assert_eq!(
        page.navigation("https://other.example/", main, true),
        offer("https://other.example/")
    );
    assert_eq!(
        page.navigation("https://example.com/w", PageTarget::NewWindow, true),
        offer("https://example.com/w")
    );
    for (address, target, clicked) in [
        ("https://other.example/", main, false),
        ("https://other.example/", PageTarget::NewWindow, false),
        ("file:///etc/passwd", main, true),
        ("tel:112", main, true),
        ("ngterm://pair", main, true),
        ("http://127.0.0.1:9000/", main, true),
        ("not an address", main, true),
    ] {
        let decided = page.navigation(address, target, clicked);
        assert_eq!(decided, PageNavigation::Refuse, "{address}");
    }
    page.set_hidden(true);
    let hidden = page.navigation("https://other.example/", main, true);
    assert_eq!(hidden, PageNavigation::Refuse);
}

#[test]
fn a_load_that_a_rule_refused_fails_with_its_reason() {
    let mut page = url_page();
    page.load_original();
    page.report(PageReport::Started);
    page.navigation("https://other.example/", PageTarget::MainFrame, false);
    page.report(PageReport::Interrupted {
        reason: "policy".to_owned(),
    });
    assert!(matches!(page.record().load, PageLoad::Failed { reason } if reason.contains("other.example")));
    page.load_original();
    page.report(PageReport::Started);
    page.report(PageReport::Responded { shows: false });
    assert_eq!(
        page.record().load,
        PageLoad::Failed {
            reason: DOWNLOAD_REFUSED.to_owned()
        }
    );
}

#[test]
fn a_step_needs_the_history_and_the_pages_leave() {
    let mut page = url_page();
    page.load_original();
    loads(&mut page, "https://example.com/a");
    commands(&mut page);
    assert_eq!(
        page.navigate(HtmlNavigation::Back),
        Err(errors::no_history(HtmlNavigation::Back))
    );
    page.report(shown("https://example.com/b", Some("B"), (true, true)));
    let record = page.record();
    assert!(record.navigation && record.can_go_back && record.can_go_forward);
    page.navigate(HtmlNavigation::Back).unwrap();
    page.navigate(HtmlNavigation::Forward).unwrap();
    page.navigate(HtmlNavigation::Browser).unwrap();
    assert_eq!(
        commands(&mut page),
        [
            PageCommand::Back,
            PageCommand::Forward,
            PageCommand::Offer {
                address: "https://example.com/b".to_owned()
            }
        ]
    );
    let mut fixed = request(&json!({"file": {"path": "/a.html"}}));
    fixed.navigation = false;
    let mut fixed = made(&fixed, false);
    fixed.report(shown("ngterm-page://x/a.html", None, (true, true)));
    assert!(!fixed.record().navigation, "the app shows no steps");
}

#[test]
fn a_reload_shows_the_page_again() {
    let mut page = url_page();
    page.load_original();
    page.reload(HtmlReloadTarget::Current);
    let load = PageCommand::Load {
        address: "https://example.com/a".to_owned(),
    };
    assert_eq!(commands(&mut page), [load.clone(), load.clone()], "nothing shows yet");
    loads(&mut page, "https://example.com/a");
    page.reload(HtmlReloadTarget::Current);
    page.reload(HtmlReloadTarget::Original);
    assert_eq!(commands(&mut page), [PageCommand::Reload, load]);
    page.report(PageReport::ProcessEnded);
    let reason = "the page stopped unexpectedly".to_owned();
    assert_eq!(page.record().load, PageLoad::Failed { reason });
    let Some(Body::PageState(told)) = page.due_state() else {
        panic!("the machine hears nothing");
    };
    assert_eq!(told.error.as_deref(), Some("web content process terminated"));
}

#[test]
fn a_reload_after_a_failed_original_loads_what_is_shown() {
    let mut page = page(&json!({"file": {"path": "/a.html"}}));
    let own = |file: &str| format!("ngterm-page://{}{file}", page.id());
    let (original, other) = (own("/a.html"), own("/b.html"));
    page.load_original();
    loads(&mut page, &other);
    commands(&mut page);
    page.reload(HtmlReloadTarget::Original);
    page.report(PageReport::Started);
    page.report(PageReport::Failed {
        reason: "gone".to_owned(),
    });
    page.reload(HtmlReloadTarget::Current);
    let load = PageCommand::Load { address: original };
    assert_eq!(commands(&mut page), [load, PageCommand::Reload]);
}

#[test]
fn only_a_bridged_page_asks_its_machine() {
    let submit = r#"{"cmd":"session.overlay.submit"}"#;
    let refused = Request::Done(Err(INVALID_REQUEST.to_owned()));
    let mut html = request(&json!({"file": {"path": "/a.html"}}));
    html.javascript = true;
    let mut html = made(&html, false);
    assert_eq!(html.request(submit), Request::Relay);
    assert_eq!(html.request("[1]"), refused);
    assert_eq!(html.request("not json"), refused);
    assert_eq!(url_page().request(submit), refused);
    assert_eq!(text_page("x").request(submit), refused);
}

#[test]
fn a_page_session_reloads_and_steps_itself() {
    let mut own = request(&json!({"file": {"path": "/a.html"}}));
    own.javascript = true;
    let mut own = made(&own, true);
    own.load_original();
    let address = format!("ngterm-page://{}/a.html", own.id());
    loads(&mut own, &address);
    commands(&mut own);
    let reload = r#"{"cmd":"session.overlay.reload"}"#;
    assert_eq!(own.request(reload), Request::Done(Ok("{}".to_owned())));
    assert_eq!(commands(&mut own), [PageCommand::Reload]);
    own.report(shown(&address, None, (true, false)));
    let back = r#"{"cmd":"session.overlay.navigate","args":{"to":"back"}}"#;
    assert_eq!(own.request(back), Request::Done(Ok("{}".to_owned())));
    assert_eq!(commands(&mut own), [PageCommand::Back]);
    let nowhere = r#"{"cmd":"session.overlay.navigate","args":{"to":"up"}}"#;
    let refused = Request::Done(Err(errors::NAVIGATION.to_owned()));
    assert_eq!(own.request(nowhere), refused);
    for unnamed in [
        r#"{"cmd":"session.overlay.navigate"}"#,
        r#"{"cmd":"session.overlay.navigate","args":{"to":null}}"#,
    ] {
        assert_eq!(own.request(unnamed), refused);
    }
    assert!(commands(&mut own).is_empty(), "a step to nowhere is no reload");
    let named = r#"{"cmd":"session.overlay.reload","args":{"to":"back"}}"#;
    assert_eq!(own.request(named), Request::Done(Ok("{}".to_owned())));
    assert_eq!(commands(&mut own), [PageCommand::Reload]);
    own.set_hidden(true);
    assert!(!own.record().hidden, "a page session never hides");
}

#[test]
fn the_machine_hears_each_change_once() {
    let mut page = url_page();
    assert_eq!(page.due_state(), None);
    page.set_hidden(true);
    let Some(Body::PageState(state)) = page.due_state() else {
        panic!("no state")
    };
    assert!(state.hidden && state.offer == Some(3) && state.page == ORIGIN);
    assert_eq!(page.due_state(), None);
    page.asked(command(5, "show", json!({})));
    page.asked(command(4, "resize", json!({"sizePercent": 40})));
    assert!(matches!(page.due_state(), Some(Body::PageState(state)) if !state.hidden && state.applied_seq == 5));
}

#[test]
fn a_forwarded_page_names_its_machines_address() {
    let plan = TunnelPlan::new("http://localhost:3000/a", 41000).unwrap();
    let cookie = PageCookie {
        host: "localhost".to_owned(),
        name: "c".to_owned(),
        value: "v".to_owned(),
    };
    let way = Way {
        plan: plan.clone(),
        cookie: cookie.clone(),
    };
    let request = request(&json!({"url": {"_0": "http://localhost:3000/a"}}));
    let mut page = Page::new(
        &request,
        place(false),
        RemotePeer::Ngterm,
        &PageTheme::default(),
        Some(way),
    )
    .unwrap();
    assert_eq!(page.setup().cookie, Some(cookie));
    page.load_original();
    let local = plan.local_url.to_string();
    assert_eq!(commands(&mut page), [PageCommand::Load { address: local.clone() }]);
    loads(&mut page, &local);
    assert!(matches!(page.due_state(), Some(Body::PageState(state))
            if state.address.as_deref() == Some("http://localhost:3000/a")));
}

#[test]
fn a_departing_page_refuses_the_actions_that_wait() {
    let mut page = text_page("one two");
    page.asked(command(1, "search", json!({"query": "one"})));
    page.asked(command(2, "search", json!({"step": "next"})));
    page.asked(command(3, "wrap", json!({"toggle": "on"})));
    let (results, _) = answers(&mut page);
    assert_eq!(results.len(), 1, "the step waits for the renderer");
    let bodies = page.departed(Some(Departure::TakenBack), true);
    let refused = bodies
        .iter()
        .filter(|body| matches!(body, Body::PageResult(result) if result.error.as_deref() == Some(NOT_SHOWN)));
    assert_eq!(refused.count(), 2);
}

#[test]
fn a_text_page_searches_wraps_and_steps_for_its_machine() {
    let mut page = text_page("one two one");
    page.asked(command(1, "search", json!({"query": "one"})));
    let (results, calls) = answers(&mut page);
    assert!(results[0].error.is_none() && results[0].offer == Some(3));
    assert!(calls[0].1.contains("ngtermTextSearch"), "{calls:?}");
    page.report(posted(
        &json!({"report": {"revision": 1, "query": "one", "count": 2, "matches": 2, "current": 1}}),
    ));

    page.asked(command(2, "search", json!({"step": "next"})));
    let (results, calls) = answers(&mut page);
    assert!(
        results.is_empty() && calls[0].1.contains("ngtermTextSearchStep"),
        "{calls:?}"
    );
    assert!(page.waits_for(calls[0].0));
    page.answered(calls[0].0, Some(r#"{"matches":2,"current":2}"#));
    let (results, _) = answers(&mut page);
    assert_eq!(results.len(), 1);
    assert!(results[0].error.is_none(), "{results:?}");

    page.asked(command(3, "search", json!({"step": "prev"})));
    let (_, calls) = answers(&mut page);
    page.answered(calls[0].0, None);
    assert_eq!(answers(&mut page).0[0].error.as_deref(), Some(NOT_LOADED));

    page.asked(command(4, "wrap", json!({"toggle": "on"})));
    let (results, calls) = answers(&mut page);
    assert!(
        results[0].error.is_none() && calls[0].1.contains("ngtermTextSetWrap"),
        "{calls:?}"
    );
    page.asked(command(5, "follow", json!({"toggle": "on"})));
    assert!(answers(&mut page).0[0].error.is_some(), "a static page follows nothing");
    page.asked(command(6, "changes", json!({"step": "next"})));
    assert!(
        answers(&mut page).0[0].error.is_some(),
        "a page of no diff has no changes"
    );
}

#[test]
fn a_step_before_the_renderer_runs_is_refused() {
    let mut page = page(&json!({"text": {"path": "/a.txt"}}));
    page.load_original();
    page.asked(command(1, "search", json!({"query": "a"})));
    page.asked(command(2, "search", json!({"step": "next"})));
    let (results, _) = answers(&mut page);
    assert_eq!(results.last().unwrap().error.as_deref(), Some(NOT_LOADED));
}

#[test]
fn a_query_typed_in_the_page_reaches_its_machine() {
    let mut page = text_page("one");
    page.report(posted(&json!({"search": "one"})));
    page.report(posted(&json!({"wrap": true})));
    let Some(Body::PageState(state)) = page.due_state() else {
        panic!("no state")
    };
    let text = serde_json::to_value(state.text.unwrap()).unwrap();
    assert!(text.to_string().contains("one"), "{text}");
    assert!(page.record().searchable && !url_page().record().searchable);
    page.search();
    let (_, calls) = answers(&mut page);
    assert!(calls.last().unwrap().1.contains("ngtermTextFocusSearch"));
}

#[test]
fn a_text_page_reopens_where_it_was_in_a_new_theme() {
    let mut page = text_page("one");
    let light = PageTheme {
        background: "#ffffff".to_owned(),
        foreground: "#000000".to_owned(),
        dark: false,
        palette: Vec::new(),
    };
    page.set_theme(&light);
    let ran = commands(&mut page);
    let [PageCommand::Install { .. }, PageCommand::Run { call, script }] = ran.as_slice() else {
        panic!("{ran:?}")
    };
    assert!(script.contains(text_bridge::NAVIGATION));
    page.answered(*call, Some(r#"{"top":120.5,"line":4,"entered":false,"file":0}"#));
    let ran = commands(&mut page);
    assert!(
        matches!(ran.as_slice(), [PageCommand::Show { html }] if html.contains("120.5")),
        "{ran:?}"
    );
    page.set_theme(&light);
    assert!(commands(&mut page).is_empty(), "the same colors change nothing");
}

fn light() -> PageTheme {
    PageTheme {
        background: "#ffffff".to_owned(),
        foreground: "#000000".to_owned(),
        dark: false,
        palette: Vec::new(),
    }
}

#[test]
fn a_new_theme_reloads_a_page_in_place() {
    let light = light();
    let mut html = page(&json!({"file": {"path": "/a.html"}}));
    html.load_original();
    let address = format!("ngterm-page://{}/a.html", html.id());
    loads(&mut html, &address);
    commands(&mut html);
    html.set_theme(&light);
    assert!(matches!(
        commands(&mut html).as_slice(),
        [PageCommand::Install { .. }, PageCommand::Reload]
    ));

    let mut markdown = page(&json!({"markdown": {"path": "/a.md"}}));
    markdown.load_original();
    markdown.built(1, Ok(Built::Html("x".to_owned())));
    loads(&mut markdown, "about:blank");
    markdown.take_effects();
    markdown.set_theme(&light);
    assert!(matches!(
        markdown.take_effects().as_slice(),
        [
            Effect::Command(PageCommand::Install { .. }),
            Effect::BuildDocument { .. }
        ]
    ));
}

#[test]
fn an_unreadable_text_fails_its_page() {
    let mut page = page(&json!({"text": {"path": "/a.txt"}}));
    page.load_original();
    let Some(Effect::ReadText { build, .. }) = page.take_effects().pop() else {
        panic!("no read")
    };
    page.text_read(build, Err("unreadable text file: /a.txt".to_owned()));
    assert!(matches!(page.record().load, PageLoad::Failed { reason } if reason.contains("/a.txt")));
}

fn tail(text: &str) -> documents::LogRead {
    documents::LogRead {
        snapshot: log_tail::snapshot(text.as_bytes(), 0, 100),
        stamp: ngterm_core::bounded_file::FileStamp {
            identity: (1, 1),
            size: text.len() as u64,
            modified: (1, 0),
        },
    }
}

#[test]
fn a_log_page_follows_while_it_is_on_screen() {
    let mut request = request(&json!({"text": {"path": LOG}}));
    request.text_log = serde_json::from_value(json!({"tail": 100, "follow": true})).unwrap();
    let mut page = made(&request, false);
    page.load_original();
    let Some(Effect::ReadLog(read)) = page.take_effects().pop() else {
        panic!("no read")
    };
    assert!(read.run().unwrap().is_none(), "the reader it was given");
    page.log_read(&read, Ok(Some(tail("one\n"))));
    assert!(matches!(commands(&mut page).as_slice(), [PageCommand::Show { .. }]));
    loads(&mut page, "about:blank");
    page.report(posted(&json!({"ready": true, "load": 1})));
    assert!(page.ticks().is_some());
    assert!(page.tick().is_some());
    page.asked(command(1, "follow", json!({"toggle": "off"})));
    assert!(answers(&mut page).0[0].error.is_none());
    page.asked(command(2, "follow", json!({"toggle": "on"})));
    page.set_hidden(true);
    assert!(page.ticks().is_none(), "a hidden log reads nothing");
}

#[test]
fn a_page_session_goes_on_only_with_the_same_page() {
    let source = json!({"file": {"path": "/a.html"}});
    let mut held = made(&request(&source), true);
    held.load_original();
    commands(&mut held);
    let next = made(&request(&source), true);
    let other = made(&request(&json!({"file": {"path": "/b.html"}})), true);
    assert!(held.is_view_of(&next) && !held.is_view_of(&other));
    let mut scripted = request(&source);
    scripted.javascript = true;
    assert!(!held.is_view_of(&made(&scripted, true)), "it was made for other rights");
    held.go_on_as(&next);
    assert_eq!(commands(&mut held).len(), 1, "a load that did not end starts again");
    let address = format!("ngterm-page://{}/a.html", held.id());
    loads(&mut held, &address);
    held.go_on_as(&next);
    assert!(commands(&mut held).is_empty());
}

#[test]
fn a_page_session_without_its_channel_reloads_on_the_next_one() {
    let mut request = request(&json!({"markdown": {"path": "/docs/a.md"}}));
    request.markdown_links = serde_json::from_value(json!({"path": "/docs/a.md", "root": "/docs"})).unwrap();
    let next = made(&request, true);
    let asks: [fn(&mut Page); 2] = [
        |page| page.set_theme(&light()),
        |page| page.reload(HtmlReloadTarget::Current),
    ];
    for ask in asks {
        let mut held = made(&request, true);
        held.load_original();
        let address = format!("ngterm-page://{}/docs/a.md", held.id());
        loads(&mut held, &address);
        commands(&mut held);

        held.channel_lost();
        ask(&mut held);
        assert!(
            !commands(&mut held).contains(&PageCommand::Reload),
            "no file would come"
        );
        assert_eq!(held.record().load, PageLoad::Loaded, "it keeps what it shows");
        held.go_on_as(&next);
        assert_eq!(commands(&mut held), [PageCommand::Reload]);

        loads(&mut held, &address);
        held.channel_lost();
        held.go_on_as(&next);
        assert!(commands(&mut held).is_empty(), "it owes nothing more");
    }
}

#[test]
fn a_page_session_that_owes_its_original_loads_that() {
    let source = json!({"file": {"path": "/a.html"}});
    let asks: [fn(&mut Page); 2] = [
        |page| {
            page.channel_lost();
            page.reload(HtmlReloadTarget::Original);
            page.reload(HtmlReloadTarget::Current);
        },
        |page| {
            page.reload(HtmlReloadTarget::Original);
            page.channel_lost();
        },
    ];
    for ask in asks {
        let mut held = made(&request(&source), true);
        let own = |file: &str| format!("ngterm-page://{}{file}", held.id());
        let (original, other) = (own("/a.html"), own("/b.html"));
        held.load_original();
        loads(&mut held, &other);
        ask(&mut held);
        commands(&mut held);
        held.go_on_as(&made(&request(&source), true));
        assert_eq!(commands(&mut held), [PageCommand::Load { address: original }]);

        held.report(PageReport::Started);
        held.report(PageReport::Committed);
        held.channel_lost();
        held.go_on_as(&made(&request(&source), true));
        assert_eq!(
            commands(&mut held),
            [PageCommand::Reload],
            "the original is what it shows"
        );
    }
}

#[test]
fn a_diff_page_steps_through_its_changes_and_files() {
    let mut page = text_page_at("/src/a.diff", "+one");
    page.report(posted(&json!({"ready": true})));
    page.report(posted(&json!({"changes": {"count": 3, "current": 1}})));
    page.report(posted(&json!({"files": {"count": 2, "current": 1, "path": "a.rs"}})));
    let state = |page: &mut Page| {
        let Some(Body::PageState(state)) = page.due_state() else {
            panic!("no state")
        };
        serde_json::to_string(&state.text.unwrap()).unwrap()
    };
    assert!(state(&mut page).contains("a.rs"));

    page.asked(command(1, "changes", json!({"step": "next"})));
    page.asked(command(2, "files", json!({"file": "2"})));
    let (results, calls) = answers(&mut page);
    assert!(results.is_empty() && calls.len() == 1, "one step at a time: {calls:?}");
    assert!(calls[0].1.contains("ngtermTextChangeStep"), "{calls:?}");
    page.answered(calls[0].0, Some(r#"{"count":3,"current":2}"#));

    let (results, calls) = answers(&mut page);
    assert!(results[0].error.is_none(), "{results:?}");
    assert!(calls[0].1.contains("ngtermTextFileGo"), "{calls:?}");
    page.answered(calls[0].0, Some(r#"{"count":2,"current":2,"path":"b.rs"}"#));
    assert!(answers(&mut page).0[0].error.is_none());
    assert!(state(&mut page).contains("b.rs"));

    page.asked(command(3, "files", json!({"file": "9"})));
    let (_, calls) = answers(&mut page);
    page.answered(calls[0].0, Some("{}"));
    assert_eq!(answers(&mut page).0[0].error.as_deref(), Some("no file 9"));
}

#[test]
fn a_page_whose_process_ended_answers_the_step_that_waits() {
    let mut page = text_page("one one");
    page.asked(command(1, "search", json!({"query": "one"})));
    page.asked(command(2, "search", json!({"step": "next"})));
    answers(&mut page);
    page.report(PageReport::ProcessEnded);
    assert_eq!(answers(&mut page).0[0].error.as_deref(), Some(NOT_LOADED));
}

#[test]
fn the_machine_steps_reloads_and_offers_its_page() {
    let mut page = url_page();
    page.load_original();
    loads(&mut page, "https://example.com/a");
    page.report(shown("https://example.com/b", None, (true, true)));
    commands(&mut page);
    let mut runs = |seq, action| {
        page.asked(command(seq, action, json!({})));
        commands(&mut page)
    };
    assert_eq!(runs(1, "back"), [PageCommand::Back]);
    assert_eq!(runs(2, "forward"), [PageCommand::Forward]);
    assert_eq!(
        runs(3, "browser"),
        [PageCommand::Offer {
            address: "https://example.com/b".to_owned()
        }]
    );
    assert_eq!(
        runs(4, "reloadOriginal"),
        [PageCommand::Load {
            address: "https://example.com/a".to_owned()
        }]
    );
}

#[test]
fn a_log_page_that_the_user_scrolls_up_stops_to_follow() {
    let mut request = request(&json!({"text": {"path": LOG}}));
    request.text_log = serde_json::from_value(json!({"tail": 100, "follow": true})).unwrap();
    let mut page = made(&request, false);
    page.load_original();
    let Some(Effect::ReadLog(read)) = page.take_effects().pop() else {
        panic!("no read")
    };
    page.log_read(&read, Ok(Some(tail("one\n"))));
    loads(&mut page, "about:blank");
    page.report(posted(&json!({"ready": true, "load": 1})));
    assert!(page.ticks().is_some());
    page.report(posted(&json!({"following": false, "top": 12.0})));
    assert!(page.ticks().is_none(), "the lines the user reads must stay");
    page.report(posted(&json!({"following": true})));
    assert!(page.ticks().is_some());
}

#[test]
fn a_page_of_json_lines_is_built_again_when_the_user_expands_it() {
    let mut page = text_page_at("/src/a.jsonl", "[1]");
    page.report(posted(&json!({"expand": true})));
    let (_, calls) = answers(&mut page);
    assert!(calls[0].1.contains("ngtermTextNavigation"), "{calls:?}");
    page.answered(calls[0].0, None);
    let shown = commands(&mut page);
    assert!(
        matches!(shown.as_slice(), [PageCommand::Show { html }] if html.contains("data-expand")),
        "{shown:?}"
    );
}
