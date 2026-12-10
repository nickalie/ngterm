//! The origin's offer book and which clicked files it offers (upstream's `SnapshotServe` cases of
//! `ServerStreamsSnapshotTests` that need no stream).

use super::*;

fn markdown_route(path: &std::path::Path) -> Route {
    Route::Markdown {
        path: path.to_path_buf(),
        session: Uuid::new_v4(),
        size_percent: None,
    }
}

fn candidate(name: &str, size: u64) -> SnapshotCandidate {
    SnapshotCandidate {
        file: PathBuf::from("/srv").join(name),
        name: name.to_owned(),
        size,
    }
}

#[test]
fn a_selector_takes_a_regular_file_within_its_pages_cap_measured_on_its_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "# hi").unwrap();
    let md = [OpenerSelector::parse("*.md").unwrap()];
    assert_eq!(
        SnapshotCandidate::find(&markdown_route(&file), &md),
        Some(SnapshotCandidate {
            file: file.clone(),
            name: "notes.md".to_owned(),
            size: 4,
        })
    );
    let go = [OpenerSelector::parse("*.go").unwrap()];
    assert_eq!(
        SnapshotCandidate::find(&markdown_route(&file), &go),
        None,
        "no selector takes it"
    );
    assert_eq!(
        SnapshotCandidate::find(&markdown_route(&file), &[]),
        None,
        "no selectors"
    );
    let folder = dir.path().join("dir.md");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(
        SnapshotCandidate::find(&markdown_route(&folder), &md),
        None,
        "not a regular file"
    );
    let reveal = Route::Reveal(file.clone());
    assert_eq!(SnapshotCandidate::find(&reveal, &md), None, "not a page route");
}

#[test]
fn a_file_over_its_pages_cap_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("big.md");
    let handle = std::fs::File::create(&file).unwrap();
    handle
        .set_len(crate::html::markdown_page::MAX_BYTES as u64 + 1)
        .unwrap();
    let md = [OpenerSelector::parse("*.md").unwrap()];
    assert_eq!(SnapshotCandidate::find(&markdown_route(&file), &md), None);
}

/// Upstream's `anOfferNobodyClaimsWithinTheWindowExpires` and the one-claim rule: a token claims once, within the
/// window of its offer, on this machine's clock.
#[test]
fn an_offer_is_claimed_once_within_its_window() {
    let start = Instant::now();
    let mut offers = SnapshotOffers::default();
    let token = offers.offer(candidate("a.md", 1), start);
    assert!(offers.claim("unknown", start).is_none());
    let claim = offers.claim(&token, start + PAGE_CLAIM_WINDOW).unwrap();
    assert!(offers.claimed.contains_key(&claim));
    assert!(offers.claim(&token, start).is_none(), "a token claims once");
    let late = offers.offer(candidate("b.md", 1), start);
    let past = start + PAGE_CLAIM_WINDOW + std::time::Duration::from_secs(1);
    assert!(offers.claim(&late, past).is_none());
    assert!(offers.is_idle(), "the unadopted claim expired with its offer");
}
