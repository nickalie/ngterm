//! Upstream's `PageServeFramesTests`, `RemotePageResourcesTests` and the admission case of
//! `ControlServerPageServeTests`.

use std::path::{Path, PathBuf};

use super::*;

fn frames() -> Vec<PageServeFrame> {
    vec![
        PageServeFrame::Resource {
            id: 1,
            path: "/Users/u/docs/img/a b.png".to_owned(),
        },
        PageServeFrame::Head {
            id: 1,
            mime_type: "image/png".to_owned(),
        },
        PageServeFrame::Chunk {
            id: 1,
            data: vec![0, 1, 2, 255, 10, 13],
        },
        PageServeFrame::End { id: 1 },
        PageServeFrame::Failure {
            id: 2,
            error: "file is outside the page's folder".to_owned(),
        },
        PageServeFrame::Cancel { id: 3 },
        PageServeFrame::Bridge {
            id: 4,
            request: r#"{"cmd":"session.overlay.submit","args":{"value":"done\nwith newline"}}"#.to_owned(),
        },
        PageServeFrame::Bridge {
            id: 5,
            request: r#"{"cmd":"session.future.thing","args":{"newArgument":[1,{"x":true}]}}"#.to_owned(),
        },
        PageServeFrame::Reply {
            id: 5,
            response: r#"{"ok":true,"result":{"id":"s1","futureField":{"nested":1}}}"#.to_owned(),
        },
    ]
}

#[test]
fn every_frame_survives_a_round_trip() {
    for frame in frames() {
        let line = encode(&frame).unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        let body = &line[..line.len() - 1];
        assert!(!body.contains(&b'\n'), "{frame:?}");
        assert_eq!(decode(body).unwrap(), frame);
    }
}

#[test]
fn a_frame_is_written_with_sorted_keys_and_unescaped_slashes() {
    let line = encode(&PageServeFrame::Resource {
        id: 7,
        path: "/a/b.css".to_owned(),
    })
    .unwrap();
    assert_eq!(line, b"{\"id\":7,\"kind\":\"resource\",\"path\":\"/a/b.css\"}\n");
    let chunk = encode(&PageServeFrame::Chunk {
        id: 1,
        data: b"hi".to_vec(),
    })
    .unwrap();
    assert_eq!(chunk, b"{\"data\":\"aGk=\",\"id\":1,\"kind\":\"chunk\"}\n");
    let head = encode(&PageServeFrame::Head {
        id: 2,
        mime_type: "text/css".to_owned(),
    })
    .unwrap();
    assert_eq!(head, b"{\"id\":2,\"kind\":\"head\",\"mimeType\":\"text/css\"}\n");
}

#[test]
fn a_full_chunk_fits_one_line_and_a_larger_one_is_refused_both_ways() {
    let full = PageServeFrame::Chunk {
        id: i64::MAX,
        data: vec![0xFF; MAX_CHUNK_BYTES],
    };
    let line = encode(&full).unwrap();
    assert!(line.len() < MAX_FRAME_BYTES);
    assert_eq!(decode(&line[..line.len() - 1]).unwrap(), full);

    let over = vec![0xFF; MAX_CHUNK_BYTES + 1];
    assert_eq!(
        encode(&PageServeFrame::Chunk {
            id: 1,
            data: over.clone()
        }),
        Err(FrameError::Oversize(over.len()))
    );
    let wire = format!(r#"{{"data":"{}","id":1,"kind":"chunk"}}"#, STANDARD.encode(&over));
    assert_eq!(decode(wire.as_bytes()), Err(FrameError::Oversize(over.len())));
}

#[test]
fn a_bridge_request_too_large_for_a_line_is_refused() {
    let value = "x".repeat(MAX_FRAME_BYTES);
    let frame = PageServeFrame::Bridge {
        id: 1,
        request: format!(r#"{{"cmd":"session.overlay.submit","args":{{"value":"{value}"}}}}"#),
    };
    assert!(matches!(encode(&frame), Err(FrameError::Oversize(_))));
}

#[test]
fn a_malformed_line_is_refused() {
    for line in [
        "not json",
        r#"{"id":1}"#,
        r#"{"kind":"resource","id":1}"#,
        r#"{"kind":"future","id":1}"#,
        r#"{"kind":"chunk","id":1,"data":"not base64!"}"#,
        "[]",
    ] {
        assert!(
            matches!(decode(line.as_bytes()), Err(FrameError::Malformed(_))),
            "{line}"
        );
    }
}

#[test]
fn an_oversize_line_is_refused_before_decoding() {
    let line = vec![b' '; MAX_FRAME_BYTES + 1];
    assert_eq!(decode(&line), Err(FrameError::Oversize(line.len())));
}

/// A grant `docs` beside a file outside it, with a link inside the grant pointing out on Unix (upstream's fixture).
/// Requests name the files under the temporary directory as the system spells it; what [`resolve`] answers is the
/// canonical path (macOS' `/private/var`, Windows' `\\?\` form), so expectations go through `canonicalize` too.
struct Docs {
    dir: tempfile::TempDir,
}

impl Docs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(docs.join("img")).unwrap();
        for file in [
            docs.join("index.html"),
            docs.join("img").join("a.png"),
            dir.path().join("secret.txt"),
        ] {
            std::fs::write(file, "x").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), docs.join("out.txt")).unwrap();
        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// `docs` joined with `parts`, one component each.
    fn docs(&self, parts: &[&str]) -> PathBuf {
        parts
            .iter()
            .fold(self.root().join("docs"), |path, part| path.join(part))
    }

    fn file(&self, grant: bool) -> HtmlSource {
        HtmlSource::File {
            path: text(&self.docs(&["index.html"])),
            grant_root: grant.then(|| text(&self.docs(&[]))),
        }
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}

#[test]
fn a_grant_serves_files_inside_it() {
    let docs = Docs::new();
    let source = docs.file(true);
    for path in [docs.docs(&["index.html"]), docs.docs(&["img", "a.png"])] {
        assert_eq!(resolve(&text(&path), &source), Some(canonical(&path)));
    }
    // a file inside the grant that does not exist yet is the file's to refuse, not the grant's
    let missing = docs.docs(&["img", "missing.png"]);
    assert_eq!(
        resolve(&text(&missing), &source),
        Some(canonical(&docs.docs(&["img"])).join("missing.png"))
    );
}

#[test]
fn a_grant_refuses_escapes() {
    let docs = Docs::new();
    let source = docs.file(true);
    let mut escapes = vec![
        docs.docs(&["..", "secret.txt"]),
        docs.root().join("secret.txt"),
        docs.docs(&[]),
        docs.docs(&["img", "..", "..", "secret.txt"]),
    ];
    if cfg!(unix) {
        escapes.push(docs.docs(&["out.txt"]));
    }
    for escape in escapes {
        assert_eq!(resolve(&text(&escape), &source), None, "{escape:?}");
    }
}

#[test]
fn no_grant_serves_only_the_pages_own_file() {
    let docs = Docs::new();
    let source = docs.file(false);
    let index = docs.docs(&["index.html"]);
    assert_eq!(resolve(&text(&index), &source), Some(canonical(&index)));
    assert_eq!(resolve(&text(&docs.docs(&["img", "a.png"])), &source), None);
}

#[test]
fn a_relative_path_or_a_url_page_serves_nothing() {
    let docs = Docs::new();
    assert_eq!(resolve("docs/index.html", &docs.file(true)), None);
    let web = HtmlSource::Url(url::Url::parse("https://example.com/").unwrap());
    assert_eq!(resolve(&text(&docs.docs(&["index.html"])), &web), None);
}

/// Upstream's `anImageOrTextPageServesOnlyItsOwnFile`, a clicked document's too.
#[test]
fn an_image_text_or_document_page_serves_only_its_own_file() {
    let docs = Docs::new();
    let (index, picture) = (docs.docs(&["index.html"]), docs.docs(&["img", "a.png"]));
    let own = |path: &Path, max_bytes: usize, check: ContentCheck| {
        Some(ContentResource {
            path: canonical(path),
            max_bytes,
            check,
        })
    };
    let image = HtmlSource::Image { path: text(&picture) };
    assert_eq!(
        content(&text(&picture), &image, None),
        own(&picture, html::image_page::MAX_BYTES, ContentCheck::Picture)
    );
    assert_eq!(content(&text(&index), &image, None), None);
    let page = HtmlSource::Text {
        path: text(&index),
        line: Some(4),
    };
    assert_eq!(
        content(&text(&index), &page, None),
        own(&index, html::text_page::MAX_BYTES, ContentCheck::Text)
    );
    assert_eq!(content(&text(&picture), &page, None), None);
    let document = HtmlSource::Document { path: text(&index) };
    assert_eq!(
        content(&text(&index), &document, None),
        own(&index, html::document_page::MAX_BYTES, ContentCheck::Text)
    );
    assert_eq!(content(&text(&picture), &document, None), None);
}

/// Upstream's `aMarkdownPageServesItsOwnFileAndPicturesInItsFolder` and `aMarkdownPageRefusesEscapes`.
#[test]
fn a_markdown_page_serves_its_own_file_and_pictures_in_its_folder_only() {
    let docs = Docs::new();
    let (index, picture) = (docs.docs(&["index.html"]), docs.docs(&["img", "a.png"]));
    let markdown = HtmlSource::Markdown { path: text(&index) };
    assert_eq!(
        content(&text(&index), &markdown, None),
        Some(ContentResource {
            path: canonical(&index),
            max_bytes: html::markdown_page::MAX_BYTES,
            check: ContentCheck::Text
        })
    );
    assert_eq!(
        content(&text(&picture), &markdown, None),
        Some(ContentResource {
            path: canonical(&picture),
            max_bytes: html::markdown_page::MAX_IMAGE_BYTES,
            check: ContentCheck::Picture
        })
    );
    let mut escapes = vec![
        docs.docs(&["..", "secret.txt"]),
        docs.root().join("secret.txt"),
        docs.docs(&[]),
        docs.docs(&["img", "..", "..", "secret.txt"]),
    ];
    if cfg!(unix) {
        escapes.push(docs.docs(&["out.txt"]));
    }
    for escape in escapes {
        assert_eq!(content(&text(&escape), &markdown, None), None, "{escape:?}");
    }
    assert_eq!(content("docs/index.html", &markdown, None), None, "a relative path");
}

/// Upstream's `aLinkPageServesMarkdownOnlyThroughTheGrantAndEverythingElseAsAPicture`: Markdown names go through the
/// grant as text, their own file included; anything else is a picture candidate anywhere in the root, resolved.
#[test]
fn a_link_page_serves_markdown_only_through_the_grant_and_everything_else_as_a_picture() {
    let docs = Docs::new();
    std::fs::create_dir_all(docs.docs(&["sub"])).unwrap();
    for name in [["a.md"], ["large.md"], [".env"]] {
        std::fs::write(docs.docs(&name), "x").unwrap();
    }
    std::fs::write(docs.docs(&["sub", "b.md"]), "x").unwrap();
    let source = HtmlSource::Markdown {
        path: text(&docs.docs(&["a.md"])),
    };
    let grant = html::markdown_page::link_grant(&text(&docs.docs(&["a.md"])), "/home/u").unwrap();
    let root = PathBuf::from(&grant.root);
    let served = |path: &Path| content(&text(path), &source, Some(&grant));
    let markdown = |path: PathBuf| ContentResource {
        path,
        max_bytes: html::markdown_page::MAX_BYTES,
        check: ContentCheck::Text,
    };
    let picture = |path: PathBuf| ContentResource {
        path,
        max_bytes: html::markdown_page::MAX_IMAGE_BYTES,
        check: ContentCheck::Picture,
    };
    assert_eq!(
        served(Path::new(&grant.path)),
        Some(markdown(PathBuf::from(&grant.path)))
    );
    assert_eq!(
        served(&root.join("sub").join("b.md")),
        Some(markdown(root.join("sub").join("b.md")))
    );
    assert_eq!(
        served(&root.join("img").join("a.png")),
        Some(picture(root.join("img").join("a.png")))
    );
    #[cfg(unix)]
    let aliases = {
        use std::os::unix::fs::symlink;
        symlink(root.join("large.md"), root.join("picture.png")).unwrap();
        symlink(root.join("a.md"), root.join("alias.png")).unwrap();
        symlink(root.join(".env"), root.join("guide.md")).unwrap();
        symlink(root.join("a.md"), docs.root().join("outside.md")).unwrap();
        // an alias is served under its target's path, and only as a picture: its bytes decide
        assert_eq!(served(&root.join("picture.png")), Some(picture(root.join("large.md"))));
        assert_eq!(served(&root.join("alias.png")), Some(picture(root.join("a.md"))));
        vec![root.join("guide.md"), root.join("out.txt")]
    };
    #[cfg(not(unix))]
    let aliases = Vec::new();
    let refused = [
        vec![
            root.join("..").join("outside.md"),
            root.join("..").join("secret.txt"),
            root.clone(),
        ],
        aliases,
    ]
    .concat();
    for path in refused {
        assert_eq!(served(&path), None, "{path:?}");
    }
    assert_eq!(content("docs/a.md", &source, Some(&grant)), None, "a relative path");
}

/// Upstream's `aLinkPageRetargetedAfterItsGrantIsJudgedAgain`: a page file turned into a link out of the folder after
/// its grant is not served.
#[cfg(unix)]
#[test]
fn a_link_page_retargeted_after_its_grant_is_judged_again() {
    let docs = Docs::new();
    let file = docs.docs(&["a.md"]);
    std::fs::write(&file, "x").unwrap();
    let grant = html::markdown_page::link_grant(&text(&file), "/home/u").unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(docs.root().join("secret.txt"), &file).unwrap();
    let source = HtmlSource::Markdown { path: text(&file) };
    assert_eq!(content(&grant.path, &source, Some(&grant)), None);
}

/// Upstream's `aFilePageIsNeverServedAsContentNorAContentPageAsAFile`.
#[test]
fn a_file_page_is_never_served_as_content_nor_a_content_page_as_a_file() {
    let docs = Docs::new();
    let index = text(&docs.docs(&["index.html"]));
    assert_eq!(content(&index, &docs.file(true), None), None);
    let markdown = HtmlSource::Markdown { path: index.clone() };
    assert_eq!(resolve(&index, &markdown), None);
}

/// A drive letter `subst` maps onto `target` for a test's span, removed on drop.
#[cfg(windows)]
struct SubstDrive(String);

#[cfg(windows)]
impl SubstDrive {
    fn new(target: &str) -> Self {
        let letter = ('D'..='Z')
            .rev()
            .map(|letter| format!("{letter}:"))
            .find(|drive| !Path::new(&format!(r"{drive}\")).exists())
            .unwrap();
        let output = std::process::Command::new("subst")
            .args([letter.as_str(), target])
            .output()
            .unwrap();
        assert!(output.status.success(), "subst {letter} {target}: {output:?}");
        Self(letter)
    }
}

#[cfg(windows)]
impl Drop for SubstDrive {
    fn drop(&mut self) {
        let _ = std::process::Command::new("subst")
            .args([self.0.as_str(), "/D"])
            .output();
    }
}

/// A grant serves a request on the volume its page named it on or on the one it resolves to, in any spelling (this
/// machine's administrative share by its name in capitals, lowercased, verbatim), and refuses a request on any other
/// volume before the file system is asked, even one that would resolve inside it (a `subst` drive onto the grant's
/// drive the page never named), so no request makes Windows open a volume, or a server, the page chose.
#[test]
#[cfg(windows)]
fn a_grant_serves_only_requests_on_the_volumes_it_names() {
    let docs = Docs::new();
    let plain_root = text(&canonical(docs.root())).strip_prefix(r"\\?\").unwrap().to_owned();
    let plain = format!(r"{plain_root}\docs");
    let (drive, rest) = plain.split_once(r":\").unwrap();
    let computer = std::env::var("COMPUTERNAME").unwrap().to_uppercase();
    let share = format!(r"\\{computer}\{drive}$\{rest}");
    let lower = format!(r"\\{}\{}$\{rest}", computer.to_lowercase(), drive.to_lowercase());
    let verbatim = format!(r"\\?\UNC\{}\{}$\{rest}", computer.to_lowercase(), drive.to_lowercase());
    let substed = SubstDrive::new(&plain_root);
    let other = format!(r"{}\docs", substed.0);
    let granted = |grant: &str| HtmlSource::File {
        path: format!(r"{grant}\index.html"),
        grant_root: Some(grant.to_owned()),
    };
    let served = |base: &str, source: &HtmlSource| {
        let index = format!(r"{base}\index.html");
        assert_eq!(resolve(&index, source), Some(canonical(Path::new(&index))), "{base}");
        assert_eq!(resolve(&format!(r"{base}\..\secret.txt"), source), None, "{base}");
    };
    // the subst drive resolves inside the grant: only the volume check refuses it
    let through_other = canonical(Path::new(&format!(r"{other}\index.html")));
    assert_eq!(through_other, canonical(&docs.docs(&["index.html"])));
    for base in [&plain, &other] {
        served(base, &granted(base));
    }
    let on_share = granted(&share);
    for base in [&share, &lower, &verbatim] {
        served(base, &on_share);
    }
    assert_eq!(resolve(&format!(r"{other}\index.html"), &granted(&plain)), None);
    // a subst drive's grant resolves onto the drive behind it, which a request may name too
    served(&plain, &granted(&other));
    let elsewhere = format!(r"\\ngterm-nowhere.invalid\{drive}$\{rest}\index.html");
    assert_eq!(resolve(&elsewhere, &on_share), None);
    assert_eq!(resolve(&format!(r"{other}\index.html"), &on_share), None);
}

/// A request whose server the URL parser would read as the grant's (percent-escaped) is on a server of its own to
/// Windows, and refused before the file system is asked: neither side exists, so only the volume check refuses it.
#[test]
#[cfg(windows)]
fn a_request_on_a_server_spelled_to_read_as_the_grants_is_refused() {
    let source = HtmlSource::File {
        path: r"\\ngterm-nowhere.invalid\share\site\index.html".to_owned(),
        grant_root: Some(r"\\ngterm-nowhere.invalid\share\site".to_owned()),
    };
    assert_eq!(
        resolve(r"\\ngterm-nowhere.invalid\share\site\a.png", &source),
        Some(PathBuf::from(r"\\ngterm-nowhere.invalid\share\site\a.png"))
    );
    for request in [
        r"\\ngterm-nowhere%2Einvalid\share\site\a.png",
        r"\\?\UNC\ngterm-nowhere%2einvalid\share\site\a.png",
    ] {
        assert_eq!(resolve(request, &source), None, "{request}");
    }
}

/// Upstream's `testAdmissionRefusesPastItsLimitUntilASlotIsReleased`.
#[test]
fn admission_refuses_past_its_limit_until_a_slot_is_released() {
    let admission = Admission::new(2);
    assert!(admission.try_acquire());
    assert!(admission.try_acquire());
    assert!(!admission.try_acquire());
    admission.release();
    assert!(admission.try_acquire());
}

#[test]
fn the_mime_type_follows_the_extension() {
    assert_eq!(mime_type(Path::new("/d/index.html")), "text/html");
    assert_eq!(mime_type(Path::new("/d/a.png")), "image/png");
    assert_eq!(mime_type(Path::new("/d/blob")), "application/octet-stream");
}
