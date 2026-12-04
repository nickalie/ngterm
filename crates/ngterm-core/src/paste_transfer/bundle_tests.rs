//! Upstream's `PasteBundleTests`.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;

use super::*;

pub(crate) struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        self.dir.path()
    }

    pub(crate) fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    pub(crate) fn folder(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = self.root().join(name);
        std::fs::create_dir_all(&path).unwrap();
        for (file, text) in files {
            self.file(&format!("{name}/{file}"), text);
        }
        path
    }
}

pub(crate) fn bundle_of(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    write(entries, &mut out, VERSION_LINE).unwrap();
    out
}

fn drain(raw: &[u8], limits: Limits) -> Result<(), PasteError> {
    let mut reader = Reader::new(Cursor::new(raw), limits);
    while let Some(header) = reader.next_header()? {
        if header.kind == Kind::File {
            reader.copy_body(&mut io::sink())?;
        }
    }
    Ok(())
}

const SMALL: Limits = Limits {
    total_bytes: 10,
    entries: 10,
};

#[test]
fn a_written_bundle_reads_back_the_same_headers_and_bytes() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt", "hello");
    let folder = fixture.folder("pics", &[("x.png", "png"), ("sub/y.txt", "why")]);

    let entries = file_entries(&[&file, &folder], Limits::STANDARD).unwrap();
    let raw = bundle_of(&entries);
    let mut reader = Reader::new(Cursor::new(raw), Limits::STANDARD);
    let mut headers = Vec::new();
    let mut bodies = HashMap::new();
    while let Some(header) = reader.next_header().unwrap() {
        if header.kind == Kind::File {
            let mut body = Vec::new();
            reader.copy_body(&mut body).unwrap();
            bodies.insert(header.path.clone(), String::from_utf8(body).unwrap());
        }
        headers.push(header);
    }

    assert_eq!(
        headers,
        entries.iter().map(|entry| entry.header.clone()).collect::<Vec<_>>()
    );
    let paths: Vec<&str> = headers.iter().map(|header| header.path.as_str()).collect();
    assert_eq!(paths, ["a.txt", "pics", "pics/sub", "pics/sub/y.txt", "pics/x.png"]);
    assert!(
        headers
            .iter()
            .filter(|header| header.root == 1)
            .all(|header| header.path.starts_with("pics"))
    );
    assert_eq!(
        bodies,
        HashMap::from([
            ("a.txt".to_owned(), "hello".to_owned()),
            ("pics/x.png".to_owned(), "png".to_owned()),
            ("pics/sub/y.txt".to_owned(), "why".to_owned()),
        ])
    );
}

#[test]
fn a_header_is_upstreams_sorted_json_line() {
    let raw = bundle_of(&image_entries(&[7, 8], "c/d.png".rsplit('/').next().unwrap(), Limits::STANDARD).unwrap());
    let mut expected = b"ngterm-paste 1\n{\"kind\":\"file\",\"path\":\"d.png\",\"root\":0,\"size\":2}\n".to_vec();
    expected.extend([7, 8]);
    assert_eq!(raw, expected);
}

#[cfg(unix)]
#[test]
fn a_folders_symlinks_are_skipped_and_an_offered_symlink_is_refused() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let target = fixture.file("target.txt", "t");
    let folder = fixture.folder("f", &[("real.txt", "r")]);
    symlink(&target, folder.join("link")).unwrap();
    let elsewhere = fixture.folder("elsewhere", &[("secret.txt", "s")]);
    symlink(&elsewhere, folder.join("dirlink")).unwrap();
    let link = fixture.root().join("top-link");
    symlink(&target, &link).unwrap();

    let paths: Vec<String> = file_entries(&[&folder], Limits::STANDARD)
        .unwrap()
        .into_iter()
        .map(|entry| entry.header.path)
        .collect();
    assert_eq!(paths, ["f", "f/real.txt"]);
    assert_eq!(
        file_entries(&[&link], Limits::STANDARD),
        Err(PasteError::Unsupported("top-link".to_owned()))
    );
}

// regression (upstream): an unreadable subfolder was skipped, so the paste reported a folder with that part missing
#[cfg(unix)]
#[test]
fn an_unreadable_subfolder_fails_the_walk() {
    use std::os::unix::fs::PermissionsExt as _;
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fixture = Fixture::new();
    let folder = fixture.folder("f", &[("ok.txt", "o"), ("locked/hidden.txt", "h")]);
    let locked = folder.join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let walked = file_entries(&[&folder], Limits::STANDARD);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(walked, Err(PasteError::Unreadable("locked".to_owned())));
}

#[test]
fn the_walk_stops_at_the_first_exceeded_limit() {
    let fixture = Fixture::new();
    let folder = fixture.folder("many", &[("1", "a"), ("2", "b"), ("3", "c"), ("4", "d")]);
    let big = fixture.file("big", &"x".repeat(11));

    let three = Limits {
        total_bytes: 100,
        entries: 3,
    };
    assert_eq!(file_entries(&[&folder], three), Err(PasteError::TooManyEntries(3)));
    assert_eq!(file_entries(&[&big], SMALL), Err(PasteError::TooLarge(10)));
    let one = Limits {
        total_bytes: 3,
        entries: 1,
    };
    assert_eq!(image_entries(&[0; 4], "i.png", one), Err(PasteError::TooLarge(3)));
    assert_eq!(file_entries(&[], Limits::STANDARD), Err(PasteError::Empty));
}

#[test]
fn an_offered_item_must_be_a_regular_file_or_folder_with_a_safe_name() {
    let fixture = Fixture::new();
    let missing = fixture.root().join("missing");
    assert_eq!(
        file_entries(&[&missing], Limits::STANDARD),
        Err(PasteError::Unsupported("missing".to_owned()))
    );
    assert_eq!(
        file_entries(&[Path::new("/")], Limits::STANDARD),
        Err(PasteError::BadPath(String::new()))
    );
    assert_eq!(
        image_entries(&[1], "../x.png", Limits::STANDARD),
        Err(PasteError::BadPath("../x.png".to_owned()))
    );
}

#[test]
fn a_file_that_shrank_since_the_walk_is_refused() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt", "hello");
    let entries = file_entries(&[&file], Limits::STANDARD).unwrap();
    std::fs::write(&file, "he").unwrap();
    assert_eq!(
        write(&entries, &mut Vec::new(), VERSION_LINE),
        Err(PasteError::Unreadable("a.txt".to_owned()))
    );
}

#[test]
fn the_reader_refuses_what_it_cannot_place_safely() {
    let line = |root: usize, path: &str, kind: &str, size: u64| {
        format!("{{\"root\":{root},\"path\":\"{path}\",\"kind\":\"{kind}\",\"size\":{size}}}\n")
    };
    let v = "ngterm-paste 1\n";
    for (raw, failure) in [
        ("ngterm-paste 2\n".to_owned(), PasteError::UnsupportedVersion),
        ("agterm-paste 1\n".to_owned(), PasteError::UnsupportedVersion),
        (v.to_owned(), PasteError::Empty),
        (
            format!("{v}{}", line(0, "../x", "file", 0)),
            PasteError::BadPath("../x".to_owned()),
        ),
        (
            format!("{v}{}", line(0, "/etc", "dir", 0)),
            PasteError::BadPath("/etc".to_owned()),
        ),
        (
            format!("{v}{}{}", line(0, "a", "dir", 0), line(0, "b/c", "file", 0)),
            PasteError::BadPath("b/c".to_owned()),
        ),
        (
            format!("{v}{}{}", line(0, "a", "file", 0), line(0, "a/c", "file", 0)),
            PasteError::BadPath("a/c".to_owned()),
        ),
        (
            format!(
                "{v}{}{}{}",
                line(0, "a", "dir", 0),
                line(0, "a/c", "dir", 0),
                line(0, "a/c", "dir", 0)
            ),
            PasteError::Duplicate("a/c".to_owned()),
        ),
        (format!("{v}{}", line(1, "a", "file", 0)), PasteError::MalformedHeader),
        (format!("{v}{}", line(0, "a", "dir", 3)), PasteError::MalformedHeader),
        (format!("{v}not json\n"), PasteError::MalformedHeader),
        (format!("{v}{}abc", line(0, "a", "file", 5)), PasteError::Truncated),
        (
            format!("{v}{}", line(0, "a", "file", 0).trim_end()),
            PasteError::Truncated,
        ),
        (format!("{v}{}", line(0, "a", "file", 11)), PasteError::TooLarge(10)),
    ] {
        assert_eq!(drain(raw.as_bytes(), SMALL), Err(failure), "{raw:?}");
    }
}

#[test]
fn a_header_line_over_the_cap_is_refused_before_it_is_parsed() {
    let mut raw = b"ngterm-paste 1\n".to_vec();
    raw.extend(std::iter::repeat_n(b'a', MAX_HEADER_BYTES + 1));
    raw.push(b'\n');
    assert_eq!(drain(&raw, Limits::STANDARD), Err(PasteError::HeaderTooLong));
}

#[test]
fn a_reader_that_skips_a_body_is_refused_at_the_next_header() {
    let entries = image_entries(&[1, 2, 3], "a.png", Limits::STANDARD).unwrap();
    let mut reader = Reader::new(Cursor::new(bundle_of(&entries)), Limits::STANDARD);
    assert!(reader.next_header().unwrap().is_some());
    assert_eq!(reader.next_header(), Err(PasteError::Truncated));
}

#[test]
fn the_temporary_bundle_reads_back_under_the_peers_version_line() {
    let entries = image_entries(&[7, 8], "c.png", Limits::STANDARD).unwrap();
    let mut file = temporary_file(&entries, AGTERM_VERSION_LINE).unwrap();
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).unwrap();
    assert!(raw.starts_with(b"agterm-paste 1\n"), "{raw:?}");
    let ours = temporary_file(&entries, VERSION_LINE).unwrap();
    let mut reader = Reader::new(ours, Limits::STANDARD);
    assert_eq!(
        reader.next_header().unwrap(),
        Some(Header::new(0, "c.png", Kind::File, 2))
    );
}

#[test]
fn a_windows_receiver_refuses_a_name_windows_would_change() {
    for name in ["a\\b", "CON", "a.", "x:y"] {
        assert_eq!(is_safe_component(name), !cfg!(windows), "{name}");
    }
    assert!(is_safe_component("report (1).png"));
}
