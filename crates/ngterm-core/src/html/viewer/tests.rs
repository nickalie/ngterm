use super::*;
use crate::html::HtmlPageFlags;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn file_page(grant: Option<&str>, flags: HtmlPageFlags) -> HtmlOverlay {
    HtmlOverlay::new(
        HtmlSource::File {
            path: "/site/index.html".to_owned(),
            grant_root: grant.map(str::to_owned),
        },
        flags,
    )
}

fn url_page(flags: HtmlPageFlags) -> HtmlOverlay {
    HtmlOverlay::new(HtmlSource::Url(url("https://example.com/start")), flags)
}

#[test]
fn a_load_ends_loaded_or_failed() {
    let mut load = LoadTracker::default();
    load.begin();
    assert_eq!(load.handle(&LoadEvent::Started), LoadOutcome::Loading);
    assert_eq!(load.handle(&LoadEvent::Committed), LoadOutcome::None);
    assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
    assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::None, "nothing pending");

    let mut failed = LoadTracker::default();
    failed.begin();
    assert_eq!(
        failed.handle(&LoadEvent::Failed("no host".to_owned())),
        LoadOutcome::Failed("no host".to_owned())
    );
    assert_eq!(
        failed.handle(&LoadEvent::Finished),
        LoadOutcome::None,
        "the failure stands"
    );
    assert_eq!(failed.handle(&LoadEvent::Cancelled), LoadOutcome::None);
}

#[test]
fn a_page_that_stops_its_load_ends_it_and_the_reload_that_waits_behind_it() {
    for reloads in [0, 1] {
        let mut load = LoadTracker::default();
        load.begin();
        load.handle(&LoadEvent::Started);
        load.handle(&LoadEvent::Committed);
        for _ in 0..reloads {
            load.begin();
        }
        assert_eq!(load.handle(&LoadEvent::Cancelled), LoadOutcome::None);
        assert_eq!(load.handle(&LoadEvent::Finished), LoadOutcome::Loaded, "{reloads}");
    }
}

/// `WebKitGTK` finishes the load that the page's own move replaces, so the move is no load of the app's.
#[test]
fn a_refused_move_of_a_page_that_still_loads_leaves_it_loaded() {
    let mut load = LoadTracker::default();
    load.begin();
    for event in [
        LoadEvent::Started,
        LoadEvent::Committed,
        LoadEvent::Cancelled,
        LoadEvent::Finished,
        LoadEvent::Started,
    ] {
        load.handle(&event);
    }
    load.responded();
    assert_eq!(load.blocked("https://other.test/"), LoadOutcome::Loaded);
    assert_eq!(
        load.handle(&LoadEvent::Interrupted("cancelled".to_owned())),
        LoadOutcome::None
    );
}

#[test]
fn an_interruption_fails_only_a_load_with_nothing_shown() {
    let interrupted = LoadEvent::Interrupted("Frame load was interrupted".to_owned());
    let mut fresh = LoadTracker::default();
    fresh.begin();
    assert_eq!(
        fresh.handle(&interrupted),
        LoadOutcome::Failed("Frame load was interrupted".to_owned())
    );
    let mut shown = LoadTracker::default();
    shown.handle(&LoadEvent::Committed);
    shown.handle(&LoadEvent::Started);
    assert_eq!(
        shown.handle(&interrupted),
        LoadOutcome::Loaded,
        "the shown document stays"
    );
    assert_eq!(shown.handle(&interrupted), LoadOutcome::None, "nothing pending");
}

#[test]
fn a_navigation_refused_before_the_load_commits_names_the_interruption() {
    let interrupted = LoadEvent::Interrupted("Frame load was interrupted".to_owned());
    let blocked = LoadOutcome::Failed("navigation blocked: http://127.0.0.1:2/".to_owned());
    // a chromeless page's first load redirected off its origin
    let mut first = LoadTracker::default();
    first.begin();
    first.handle(&LoadEvent::Started);
    first.refused("http://127.0.0.1:2/");
    assert_eq!(first.handle(&interrupted), blocked);
    // an app reload over a shown document fails the same way
    let mut reload = LoadTracker::default();
    reload.handle(&LoadEvent::Committed);
    reload.handle(&LoadEvent::Finished);
    reload.begin();
    reload.refused("http://127.0.0.1:2/");
    assert_eq!(reload.handle(&interrupted), blocked);
    // after the load commits a refusal is a subframe's: an interruption keeps its own name
    let mut framed = LoadTracker::default();
    framed.begin();
    framed.handle(&LoadEvent::Committed);
    framed.refused("http://127.0.0.1:2/frame.html");
    assert_eq!(framed.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
    let mut later = LoadTracker::default();
    later.begin();
    later.handle(&LoadEvent::Committed);
    later.refused("http://127.0.0.1:2/frame.html");
    later.handle(&LoadEvent::Started);
    assert_eq!(
        later.handle(&interrupted),
        LoadOutcome::Loaded,
        "the shown document stays"
    );
    // a page's own load over a shown document (a script's same-origin navigation) redirected off its origin
    let mut own = LoadTracker::default();
    own.begin();
    own.handle(&LoadEvent::Started);
    own.handle(&LoadEvent::Committed);
    assert_eq!(own.handle(&LoadEvent::Finished), LoadOutcome::Loaded);
    own.handle(&LoadEvent::Started);
    own.refused("http://127.0.0.1:2/");
    assert_eq!(own.handle(&interrupted), blocked);
    // the load's main response ends the window: an earlier refusal was the old document's, a later one too
    for refused_first in [true, false] {
        let mut responded = LoadTracker::default();
        responded.handle(&LoadEvent::Committed);
        responded.begin();
        if refused_first {
            responded.refused("http://127.0.0.1:2/frame.html");
        }
        responded.responded();
        responded.refused("http://127.0.0.1:2/frame.html");
        assert_eq!(
            responded.handle(&interrupted),
            LoadOutcome::Loaded,
            "an unshowable response keeps the shown document"
        );
    }
    // nothing pending records nothing
    let mut idle = LoadTracker::default();
    idle.refused("http://127.0.0.1:2/");
    idle.handle(&LoadEvent::Started);
    assert_eq!(
        idle.handle(&interrupted),
        LoadOutcome::Failed("Frame load was interrupted".to_owned())
    );
}

#[test]
fn a_blocked_response_fails_an_app_load_or_one_with_nothing_shown() {
    let mut explicit = LoadTracker::default();
    explicit.handle(&LoadEvent::Committed);
    explicit.begin();
    assert_eq!(
        explicit.blocked("https://other.test/"),
        LoadOutcome::Failed("navigation blocked: https://other.test/".to_owned())
    );
    let mut own = LoadTracker::default();
    own.handle(&LoadEvent::Committed);
    own.handle(&LoadEvent::Started);
    assert_eq!(own.blocked("https://other.test/"), LoadOutcome::Loaded);
    assert_eq!(LoadTracker::default().blocked("https://x.test/"), LoadOutcome::None);
    let mut gone = LoadTracker::default();
    gone.handle(&LoadEvent::Committed);
    assert_eq!(
        gone.handle(&LoadEvent::Terminated),
        LoadOutcome::Failed("web content process terminated".to_owned())
    );
    assert!(!gone.committed());
}

#[test]
fn the_page_shown_follows_upstreams_page_url() {
    let browse = url_page(HtmlPageFlags {
        browse: true,
        ..HtmlPageFlags::default()
    });
    let shown = url("https://moved.test/x");
    assert_eq!(
        page_url(&browse, None, Some(&shown)),
        Some(url("https://example.com/start"))
    );
    assert_eq!(page_url(&browse, Some(&shown), None), Some(shown.clone()));
    let text = file_page(None, HtmlPageFlags::default());
    assert_eq!(
        page_url(&text, None, Some(&url("about:blank"))),
        Some(url("file:///site/index.html"))
    );
    let granted = file_page(Some("/site"), HtmlPageFlags::default());
    let other = url("file:///site/other.html");
    assert_eq!(page_url(&granted, None, Some(&other)), Some(other.clone()));
    assert_eq!(
        page_url(&granted, None, Some(&url("about:blank"))),
        Some(url("file:///site/index.html"))
    );
    let info = page_info(&url("file:///site/a%20b.html"), Some(""), true, false);
    assert_eq!(
        info,
        HtmlPageInfo {
            page: "/site/a b.html".to_owned(),
            title: None,
            can_go_back: true,
            can_go_forward: false,
        }
    );
    assert_eq!(
        page_info(&url("https://example.com/"), Some("Home"), false, false).title,
        Some("Home".to_owned())
    );
}

#[test]
fn the_browser_gets_a_file_pages_own_file_and_a_url_pages_web_address() {
    let granted = file_page(Some("/site"), HtmlPageFlags::default());
    assert_eq!(
        browser_url(&granted, None, Some(&url("file:///site/other.html"))),
        Some(url("file:///site/index.html"))
    );
    let pinned = url_page(HtmlPageFlags::default());
    let next = url("https://example.com/next");
    assert_eq!(browser_url(&pinned, None, Some(&next)), Some(next.clone()));
    assert_eq!(
        browser_url(&pinned, None, Some(&url("about:blank"))),
        Some(url("https://example.com/start"))
    );
    let browse = url_page(HtmlPageFlags {
        browse: true,
        ..HtmlPageFlags::default()
    });
    assert_eq!(
        browser_url(&browse, None, Some(&next)),
        Some(url("https://example.com/start")),
        "a browsing page takes its address at commit"
    );
}

#[test]
fn a_shown_address_moves_on_its_origin_only() {
    let shown = url("https://a.test/one");
    let same = url("https://a.test/one#two");
    assert_eq!(shown_after_change(Some(&shown), Some(&same)), Some(same.clone()));
    assert_eq!(
        shown_after_change(Some(&shown), Some(&url("https://b.test/"))),
        Some(shown.clone())
    );
    assert_eq!(shown_after_change(None, Some(&same)), None);
    let file = url("file:///a.html");
    assert_eq!(
        shown_after_change(Some(&file), Some(&url("file:///b.html"))),
        Some(url("file:///b.html")),
        "no web origin on either side compares equal"
    );
}

#[test]
fn the_strip_follows_the_flags_and_the_source() {
    use StripItem::{Back, Browser, Close, CopyLink, Files, Forward, Hide, Identity, Reload};
    assert_eq!(
        strip_items(&file_page(None, HtmlPageFlags::default()), true),
        Some(vec![Identity, Hide, Close])
    );
    let navigation = HtmlPageFlags {
        navigation: true,
        ..HtmlPageFlags::default()
    };
    assert_eq!(
        strip_items(&file_page(None, navigation), true),
        Some(vec![Back, Forward, Reload, Identity, Browser, Files, Hide, Close])
    );
    assert_eq!(
        strip_items(&url_page(navigation), true),
        Some(vec![Back, Forward, Reload, Identity, Browser, CopyLink, Hide, Close])
    );
    let chromeless = HtmlPageFlags {
        chromeless: true,
        navigation: true,
        ..HtmlPageFlags::default()
    };
    assert_eq!(strip_items(&file_page(None, chromeless), true), None);
    // a chromeless loopback URL page (#750) has no strip either
    let loopback = HtmlOverlay::new(
        HtmlSource::Url(url("http://127.0.0.1:8792/")),
        HtmlPageFlags {
            chromeless: true,
            ..HtmlPageFlags::default()
        },
    );
    assert_eq!(strip_items(&loopback, true), None);
    // a page shown for another machine offers no hand-off of a file that is not here
    let mut replica = HtmlOverlay::new(
        HtmlSource::Replica {
            path: "/origin/docs/index.html".to_owned(),
            content: crate::html::ReplicaContent::Html,
        },
        navigation,
    );
    replica.replica_of = Some(uuid::Uuid::new_v4());
    assert_eq!(
        strip_items(&replica, true),
        Some(vec![Back, Forward, Reload, Identity, Hide, Close])
    );
    assert_eq!(browser_url(&replica, None, None), None);
    assert_eq!(identity_tooltip(&replica), "/origin/docs/index.html");
}

/// Upstream's c43bf01: the strip offers Hide only while the title bar's overlays button is on, for every kind of
/// page; the close button ends it either way, and a chromeless page still has no strip.
#[test]
fn the_strip_offers_hide_only_while_the_overlays_button_is_on() {
    use StripItem::{Back, Browser, Close, CopyLink, Files, Forward, Hide, Identity, Reload};
    let navigation = HtmlPageFlags {
        navigation: true,
        ..HtmlPageFlags::default()
    };
    let mut replica = HtmlOverlay::new(
        HtmlSource::Replica {
            path: "/origin/docs/index.html".to_owned(),
            content: crate::html::ReplicaContent::Html,
        },
        navigation,
    );
    replica.replica_of = Some(uuid::Uuid::new_v4());
    let pages = [
        (file_page(None, HtmlPageFlags::default()), vec![Identity, Close]),
        (
            file_page(None, navigation),
            vec![Back, Forward, Reload, Identity, Browser, Files, Close],
        ),
        (
            url_page(navigation),
            vec![Back, Forward, Reload, Identity, Browser, CopyLink, Close],
        ),
        (replica, vec![Back, Forward, Reload, Identity, Close]),
    ];
    for (page, without) in pages {
        assert_eq!(strip_items(&page, false), Some(without.clone()), "{:?}", page.source);
        let mut with = without;
        with.insert(with.len() - 1, Hide);
        assert_eq!(strip_items(&page, true), Some(with), "{:?}", page.source);
    }
    let chromeless = HtmlPageFlags {
        chromeless: true,
        ..HtmlPageFlags::default()
    };
    assert_eq!(strip_items(&file_page(None, chromeless), false), None);
}

/// A page companion's page is its row: its strip never offers Hide (upstream's `hideShown` with `content == .terminal`).
#[test]
fn a_page_companions_strip_offers_no_hide() {
    use StripItem::{Close, Identity};
    let mut row = file_page(None, HtmlPageFlags::default());
    row.row = true;
    assert_eq!(strip_items(&row, true), Some(vec![Identity, Close]));
}

/// A replica of a Windows machine's page reads that machine's files in its spelling, whatever OS shows it and
/// even after the engine respelled the address's `\` as `/`, as `WebView2` does.
#[test]
fn a_replica_of_a_windows_page_reads_the_files_as_windows_spells_them() {
    let page = uuid::Uuid::new_v4();
    let origin = r"C:\Users\u\my docs\index.html";
    let address = crate::html::replica_file_url(page, origin).unwrap();
    assert!(!address.as_str().contains('\\'), "{address}");
    assert_eq!(replica_read(address.as_str(), page, origin).as_deref(), Some(origin));
    let respelled = format!("ngterm-page://{page}/C:/Users/u/my%20docs/index.html");
    assert_eq!(replica_read(&respelled, page, origin).as_deref(), Some(origin));
    let asset = address.join("img/a.png").unwrap();
    assert_eq!(
        replica_read(asset.as_str(), page, origin).as_deref(),
        Some(r"C:\Users\u\my docs\img\a.png")
    );
    let rooted = address.join("/site.css").unwrap();
    assert_eq!(
        replica_read(rooted.as_str(), page, origin).as_deref(),
        Some(r"C:\site.css")
    );
    assert_eq!(replica_read(asset.as_str(), uuid::Uuid::new_v4(), origin), None);
}

#[test]
fn a_report_the_model_has_not_applied_yet_does_not_hide_the_next_one() {
    let info = |title: Option<&str>| HtmlPageInfo {
        page: "/tmp/page.html".to_owned(),
        title: title.map(str::to_owned),
        can_go_back: false,
        can_go_forward: false,
    };
    let titled = info(Some("Page"));
    let cleared = info(None);
    // settled: the model and the last post hold it
    assert!(!needs_report(Some(&titled), Some(&titled), &titled));
    // a reload cleared the title (posted, not applied yet), then the title came back
    assert!(needs_report(Some(&titled), Some(&cleared), &titled));
    // the model moved on its own (a reload's reset) while the last post still holds it
    assert!(needs_report(Some(&cleared), Some(&titled), &titled));
    // the first report
    assert!(needs_report(None, None, &titled));
}

#[test]
fn the_identity_tooltip_names_the_page_shown_else_the_source() {
    let mut page = url_page(HtmlPageFlags::default());
    assert_eq!(identity_tooltip(&page), "https://example.com/start");
    page.current = Some(page_info(&url("https://example.com/next"), None, false, false));
    assert_eq!(identity_tooltip(&page), "https://example.com/next");
}

#[test]
fn a_changed_theme_reinstalls_and_reloads_only_a_file_page() {
    let palette: Vec<String> = (0..16).map(|slot| format!("#{slot:02x}0000")).collect();
    let dark = HtmlOverlayTheme::new("#101010", "#eeeeee", true, &palette);
    let light = HtmlOverlayTheme::new("#fafafa", "#111111", false, &palette);
    assert_eq!(theme_change(&dark, &dark.clone(), true), ThemeChange::Unchanged);
    assert_eq!(theme_change(&dark, &dark.clone(), false), ThemeChange::Unchanged);
    assert_eq!(theme_change(&dark, &light, true), ThemeChange::ReinstallAndReload);
    assert_eq!(
        theme_change(&dark, &light, false),
        ThemeChange::Reinstall,
        "a URL page gets the new variables at its next load only"
    );
    let recolored = HtmlOverlayTheme::new("#101010", "#eeeeee", true, &[]);
    assert_eq!(
        theme_change(&dark, &recolored, false),
        ThemeChange::Reinstall,
        "a palette change alone is a change"
    );
}

#[test]
fn document_sources_keep_the_original_path_after_text_loads_and_fragments() {
    let path = std::env::temp_dir().join("document.md").to_string_lossy().into_owned();
    for source in [
        HtmlSource::Image { path: path.clone() },
        HtmlSource::Markdown { path: path.clone() },
        HtmlSource::Pdf { path: path.clone() },
    ] {
        let overlay = HtmlOverlay::new(source, HtmlPageFlags::default());
        let blank = url("about:blank#heading");
        assert_eq!(
            page_url(&overlay, Some(&blank), Some(&blank)),
            Url::from_file_path(&path).ok()
        );
    }
    let markdown = HtmlOverlay::new(HtmlSource::Markdown { path }, HtmlPageFlags::default());
    assert!(browser_url(&markdown, None, None).is_none());
    assert!(!strip_items(&markdown, false).unwrap().contains(&StripItem::Files));
}

/// Upstream's `reportFailure` for a link page: a failed link over a shown file settles loaded, a failed first load
/// fails, and nothing pending ends nothing.
#[test]
fn a_link_pages_failed_load_keeps_a_shown_file() {
    let mut load = LoadTracker::default();
    assert_eq!(load.failed_over_shown("gone".to_owned()), LoadOutcome::None);
    load.begin();
    assert_eq!(
        load.failed_over_shown("gone".to_owned()),
        LoadOutcome::Failed("gone".to_owned())
    );
    load.begin();
    load.handle(&LoadEvent::Committed);
    load.handle(&LoadEvent::Finished);
    load.handle(&LoadEvent::Started);
    assert_eq!(load.failed_over_shown("gone".to_owned()), LoadOutcome::Loaded);
}

/// A Markdown link page shown for another machine reports the file it last committed by that machine's path, its own
/// file before that, and reads only its own page's addresses.
#[test]
fn a_replica_link_page_shows_and_reads_the_origins_paths() {
    let grant = crate::html::markdown_page::MarkdownLinkGrant {
        path: "/nowhere/docs/README.md".to_owned(),
        root: "/nowhere/docs".to_owned(),
    };
    let page = HtmlOverlay::linked(
        HtmlSource::Replica {
            path: grant.path.clone(),
            content: crate::html::ReplicaContent::Markdown,
        },
        HtmlPageFlags {
            navigation: true,
            ..HtmlPageFlags::default()
        },
        Some(grant.clone()),
    );
    let guide = crate::html::replica_file_url(page.id, "/nowhere/docs/sub/guide.md").unwrap();
    let reported = |shown: Option<&Url>| page_url(&page, shown, Some(&guide)).map(|url| file_path(&url));
    assert_eq!(reported(Some(&guide)).as_deref(), Some("/nowhere/docs/sub/guide.md"));
    assert_eq!(reported(None).as_deref(), Some("/nowhere/docs/README.md"));
    assert_eq!(
        replica_read(guide.as_str(), page.id, &grant.root).as_deref(),
        Some("/nowhere/docs/sub/guide.md")
    );
    assert_eq!(replica_read(guide.as_str(), uuid::Uuid::new_v4(), &grant.root), None);
}

/// A Markdown link page shown for a Windows machine reports the file it shows on any host, so its history and
/// identity reach the model.
#[test]
fn a_windows_replica_link_page_reports_its_file_on_any_host() {
    for (root, windows, posix) in [
        (r"C:\docs", r"C:\docs", "/C:/docs"),
        (r"\\server\share\docs", r"\\server\share\docs", "/server/share/docs"),
        (r"\\?\C:\docs", r"C:\docs", "/?/C:/docs"),
    ] {
        let grant = crate::html::markdown_page::MarkdownLinkGrant {
            path: format!(r"{root}\README.md"),
            root: root.to_owned(),
        };
        let page = HtmlOverlay::linked(
            HtmlSource::Replica {
                path: grant.path.clone(),
                content: crate::html::ReplicaContent::Markdown,
            },
            HtmlPageFlags {
                navigation: true,
                ..HtmlPageFlags::default()
            },
            Some(grant.clone()),
        );
        let guide = crate::html::replica_file_url(page.id, &format!(r"{root}\sub\guide.md")).unwrap();
        let shown = page_url(&page, Some(&guide), Some(&guide)).map(|url| file_path(&url));
        let own = page_url(&page, None, None).map(|url| file_path(&url));
        let (folder, separator) = if cfg!(windows) { (windows, r"\") } else { (posix, "/") };
        assert_eq!(
            shown,
            Some(format!("{folder}{separator}sub{separator}guide.md")),
            "{root}"
        );
        assert_eq!(own, Some(format!("{folder}{separator}README.md")), "{root}");
    }
}
