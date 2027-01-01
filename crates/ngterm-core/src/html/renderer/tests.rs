use super::*;

/// [`build_replica_page`] as `WebKit`'s pages are built.
fn built_page(path: &str, content: ReplicaContent, read: &mut OriginRead<'_>) -> Result<Built, String> {
    build_replica_page(path, content, crate::html::document_page::page, read)
}

fn picture(byte: u8, mime_type: &str) -> StagedFile {
    StagedFile {
        mime_type: mime_type.to_owned(),
        bytes: vec![byte],
    }
}

fn document(built: Built) -> String {
    let Built::Html(html) = built else {
        panic!("a picture, not a document")
    };
    html
}

fn png(width: u32) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            &vec![7; (width * 4) as usize],
            width,
            1,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes
}

/// Reads from `files` (path to bytes) as an origin's channel would, recording each path and cap asked.
fn origin(
    files: Vec<(String, Vec<u8>)>,
    asked: &mut Vec<(String, usize)>,
) -> impl FnMut(&str, usize, ContentFailures) -> Result<Vec<u8>, String> + '_ {
    move |path: &str, limit: usize, failures: ContentFailures| {
        asked.push((path.to_owned(), limit));
        files
            .iter()
            .find(|(file, _)| file == path)
            .map(|(_, bytes)| bytes.clone())
            .ok_or(failures.unreadable)
    }
}

fn os(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{}", path.replace('/', "\\"))
    } else {
        path.to_owned()
    }
}

/// Upstream's `ImagePageSourceTests`: a staged picture is served once at its load's address, a newer load's
/// replaces it, a clear drops it, and no other address gets anything.
#[test]
fn a_staged_picture_is_served_once_at_its_loads_address() {
    let page = uuid::Uuid::from_u128(7);
    let mut stage = FileStage::default();
    let url = stage.stage(page, PICTURE_SEGMENT, 2, picture(1, "image/png")).unwrap();
    assert_eq!(
        url.as_str(),
        format!("{}://{page}/image/2", crate::html::REPLICA_SCHEME)
    );
    assert!(crate::html::replica_url_of(&url, page));
    assert_eq!(stage.take("/image/3"), None);
    assert_eq!(stage.take("/style.css"), None);
    assert_eq!(stage.take(url.path()), Some(picture(1, "image/png")));
    assert_eq!(stage.take(url.path()), None);

    let older = stage.stage(page, PICTURE_SEGMENT, 3, picture(1, "image/png")).unwrap();
    let newer = stage.stage(page, PICTURE_SEGMENT, 4, picture(2, "image/gif")).unwrap();
    assert_eq!(stage.take(older.path()), None);
    assert_eq!(stage.take(newer.path()), Some(picture(2, "image/gif")));

    let dropped = stage.stage(page, PICTURE_SEGMENT, 5, picture(3, "image/png")).unwrap();
    stage.clear();
    assert_eq!(stage.take(dropped.path()), None);

    let served = stage.stage(page, PICTURE_SEGMENT, 6, picture(4, "image/png")).unwrap();
    let other = crate::html::replica_url(uuid::Uuid::from_u128(8), served.path()).unwrap();
    assert_eq!(stage.serve(page, other.as_str()), None, "another page's address");
    assert_eq!(stage.serve(page, "not an address"), None);
    assert_eq!(stage.serve(page, served.as_str()), Some(picture(4, "image/png")));
    assert_eq!(stage.serve(page, served.as_str()), None);
}

#[test]
fn a_staged_file_waits_at_its_address_until_its_read() {
    let [page, other] = [7, 8].map(uuid::Uuid::from_u128);
    let mut stage = FileStage::default();
    let older = stage
        .stage(page, pdf_page::SEGMENT, 1, picture(1, pdf_page::MIME))
        .unwrap();
    let newer = stage
        .stage(page, pdf_page::SEGMENT, 2, picture(2, pdf_page::MIME))
        .unwrap();
    assert!(stage.holds(page, &newer));
    assert!(!stage.holds(page, &older) && !stage.holds(other, &newer));
    assert!(stage.serve(page, newer.as_str()).is_some());
    assert!(!stage.holds(page, &newer), "its read took it");
}

#[test]
fn only_image_pages_serve_a_picture() {
    assert!(serves_staged(&HtmlSource::Image {
        path: "/a.png".to_owned()
    }));
    assert!(serves_staged(&HtmlSource::Replica {
        path: "/a.png".to_owned(),
        content: ReplicaContent::Image { width: 1, height: 1 },
    }));
    assert!(!serves_staged(&HtmlSource::Replica {
        path: "/a.html".to_owned(),
        content: ReplicaContent::Html,
    }));
    assert!(!serves_staged(&HtmlSource::Markdown {
        path: "/a.md".to_owned()
    }));
}

/// Upstream's `testAMarkdownReplicaRendersWithItsFetchedPictureAndNoBridge` at the builder: the page's own file
/// under its kind's cap, then each picture inside its folder there under the shared budget, embedded; a reference
/// leaving the folder is never asked for.
#[test]
fn a_markdown_replica_builds_with_its_fetched_picture() {
    let (doc, shot) = (os("/o/docs/doc.md"), os("/o/docs/shot.png"));
    let markdown = b"# Remote\n\n![s](shot.png) ![x](../outside.png)\n".to_vec();
    let mut asked = Vec::new();
    let html = built_page(
        &doc,
        ReplicaContent::Markdown,
        &mut origin(vec![(doc.clone(), markdown), (shot.clone(), png(40))], &mut asked),
    )
    .map(document)
    .unwrap();
    assert_eq!(
        asked,
        [(doc, markdown_page::MAX_BYTES), (shot, markdown_page::MAX_IMAGE_BYTES)]
    );
    assert!(html.contains("data:image/png;base64,"), "{html}");
    assert!(html.contains("# Remote"));
    assert_eq!(
        renderer(&HtmlSource::Replica {
            path: String::new(),
            content: ReplicaContent::Markdown
        }),
        Some(format!("{};\n{ESCAPE}", script()))
    );
}

/// Upstream's `replicaLinkSource` at the builder: the requested file there under the Markdown cap, built with its
/// links kept and its picture read there; a refusal keeps the reason that machine gave, and a missing file is worded
/// as the local probe words it.
#[test]
fn a_replica_link_page_builds_each_linked_file_from_the_origins_bytes_with_links() {
    let (guide, shot) = (os("/o/docs/sub/guide.md"), os("/o/docs/sub/shot.png"));
    let markdown = b"# Guide\n\n[back](../readme.md) ![s](shot.png)\n".to_vec();
    let mut asked = Vec::new();
    let html = build_replica_link(
        &guide,
        &mut origin(vec![(guide.clone(), markdown), (shot.clone(), png(4))], &mut asked),
    )
    .unwrap();
    assert_eq!(
        asked,
        [
            (guide.clone(), markdown_page::MAX_BYTES),
            (shot, markdown_page::MAX_IMAGE_BYTES)
        ]
    );
    assert!(
        html.contains("data-links=\"local\"") && html.contains("data:image/png;base64,"),
        "{html}"
    );
    let missing = os("/o/docs/missing.md");
    assert_eq!(
        build_replica_link(&missing, &mut origin(Vec::new(), &mut Vec::new())),
        Err(format!("unreadable markdown file: {missing}"))
    );
    let mut refused = |path: &str, _: usize, _: ContentFailures| Err(format!("not a linked markdown file: {path}"));
    assert_eq!(
        build_replica_link(&guide, &mut refused),
        Err(format!("not a linked markdown file: {guide}"))
    );
    let mut plain_asked = Vec::new();
    let plain = built_page(
        &guide,
        ReplicaContent::Markdown,
        &mut origin(vec![(guide.clone(), b"[b](b.md)".to_vec())], &mut plain_asked),
    )
    .map(document)
    .unwrap();
    assert!(!plain.contains("data-links"), "{plain}");
}

/// An image or document replica builds the page a local one of its kind shows from the fetched bytes, judged here
/// again; a failed read keeps its reason; an HTML replica loads through its scheme and a text one through its
/// bridge, never here.
#[test]
fn a_content_replica_builds_its_kinds_page_from_fetched_bytes() {
    let path = os("/o/a");
    let build = |content, bytes: Vec<u8>| {
        let mut asked = Vec::new();
        built_page(&path, content, &mut origin(vec![(path.clone(), bytes)], &mut asked))
    };
    let mut asked = Vec::new();
    let picture = built_page(
        &path,
        ReplicaContent::Image { width: 3, height: 1 },
        &mut origin(vec![(path.clone(), png(3))], &mut asked),
    );
    assert_eq!(
        picture,
        Ok(Built::Picture(StagedFile {
            mime_type: "image/png".to_owned(),
            bytes: png(3)
        }))
    );
    assert_eq!(asked, [(path.clone(), crate::html::image_page::MAX_BYTES)]);
    assert_eq!(
        build(ReplicaContent::Image { width: 1, height: 1 }, b"<svg/>".to_vec()).unwrap_err(),
        format!("not a png, jpg, gif or webp image: {path}")
    );
    let page = build(ReplicaContent::Document, b"<p>review</p>".to_vec())
        .map(document)
        .unwrap();
    assert!(page.contains(crate::html::document_page::POLICY), "{page}");
    let mut refused = |_: &str, _: usize, _: ContentFailures| Err("file is too large for the page: /o/a".to_owned());
    assert_eq!(
        built_page(&path, ReplicaContent::Document, &mut refused).unwrap_err(),
        "file is too large for the page: /o/a"
    );
    for content in [ReplicaContent::Html, ReplicaContent::Text { line: None }] {
        assert_eq!(build(content, Vec::new()).unwrap_err(), errors::REMOTE_FILE);
    }
    let text_replica = HtmlSource::Replica {
        path: path.clone(),
        content: ReplicaContent::Text { line: None },
    };
    assert_eq!(renderer(&text_replica), Some(format!("{};\n{ESCAPE}", text_script())));
}

/// Every viewer page reports the Esc it left unhandled, a picture with no renderer of its own; a web page owns Esc
/// and runs no report (#1110).
#[test]
fn every_viewer_page_reports_an_unhandled_escape_and_a_web_page_none() {
    let image = HtmlSource::Image {
        path: "/tmp/a.png".to_owned(),
    };
    assert_eq!(renderer(&image), Some(format!(";\n{ESCAPE}")));
    let pdf = HtmlSource::Pdf {
        path: "/tmp/a.pdf".to_owned(),
    };
    assert_eq!(renderer(&pdf), renderer(&image));
    let markdown = HtmlSource::Markdown {
        path: "/tmp/a.md".to_owned(),
    };
    assert!(renderer(&markdown).is_some_and(|script| script.ends_with(ESCAPE)));
    let web = [
        HtmlSource::File {
            path: "/tmp/a.html".to_owned(),
            grant_root: None,
        },
        HtmlSource::Url(url::Url::parse("http://localhost:5001/").unwrap()),
        HtmlSource::Document {
            path: "/tmp/a.html".to_owned(),
        },
    ];
    for source in web {
        assert_eq!(renderer(&source), None, "{source:?}");
    }
    assert!(escape_report(r#"{"escape":true}"#));
    assert!(!escape_report(r#"{"ready":true}"#));
    assert!(!escape_report(r#"{"escape":"yes"}"#));
    assert!(!escape_report("escape"));
}

#[test]
fn a_text_page_runs_the_text_renderer() {
    let source = HtmlSource::Text {
        path: "/tmp/main.go".to_owned(),
        line: Some(2),
    };
    assert_eq!(renderer(&source), Some(format!("{};\n{ESCAPE}", text_script())));
    let script = text_script();
    let text = script.find(TEXT).expect("text.js");
    let repaint = script.find(TEXT_REPAINT).expect("the repaint fix");
    assert!(repaint < text, "the fix patches Highlight before text.js runs");
    let split = script.find(TEXT_SPLIT).expect("the split fix");
    assert!(
        split < text,
        "the fix patches the code element's writes before text.js runs"
    );
    assert!(script.contains(TEXT_FILE_LIST), "the file list's report");
    let late_press = script.find(TEXT_LATE_PRESS).expect("the late press guard");
    assert!(text < late_press, "the guard wraps a function that text.js sets");
    let caret = script.find(TEXT_CARET).expect("the caret's return");
    let ready = script.rfind("ready: true").expect("the wrapper's ready report");
    assert!(
        text < caret && caret < ready,
        "the field has the keyboard before the page reports ready"
    );
    let style = text_style();
    assert!(style.contains(STYLE) && style.contains(TEXT_STYLE) && style.ends_with(TEXT_NARROW_STYLE));
}
