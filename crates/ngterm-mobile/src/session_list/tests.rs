use super::*;

const MACHINE: &str = "build-01";

fn session(id: &str, parent: Option<&str>) -> ListedSession {
    ListedSession {
        id: id.to_owned(),
        parent: parent.map(str::to_owned),
        name: id.to_owned(),
        cwd: format!("/home/nick/{id}"),
        context: None,
        status: None,
    }
}

fn kept(session_id: &str) -> CollapsedSession {
    CollapsedSession {
        machine_id: MACHINE.to_owned(),
        session_id: session_id.to_owned(),
    }
}

// the screenshot's machine: a parent with companions, one nested further, and a session on its own
fn family() -> Vec<ListedSession> {
    vec![
        ListedSession {
            status: Some("Working".to_owned()),
            ..session("alpha", None)
        },
        session("fw-admin", Some("alpha")),
        ListedSession {
            cwd: "/srv/backend".to_owned(),
            ..session("fw-backend", Some("alpha"))
        },
        session("api-tests", Some("fw-backend")),
        ListedSession {
            context: Some("Rewrite the install guide".to_owned()),
            status: Some("Done".to_owned()),
            ..session("docs", None)
        },
    ]
}

fn ids(rows: &[ShownSession]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

fn shown_on(query: &str, collapsed: &[&str]) -> Vec<ShownSession> {
    shown_sessions(
        MACHINE.to_owned(),
        family(),
        query.to_owned(),
        collapsed.iter().map(|id| kept(id)).collect(),
    )
}

#[test]
fn a_blank_query_shows_every_session_expanded_with_its_companion_count() {
    let rows = shown_on("  ", &[]);
    assert_eq!(ids(&rows), ["alpha", "fw-admin", "fw-backend", "api-tests", "docs"]);
    let alpha = &rows[0];
    assert_eq!((alpha.companions, alpha.collapsed, alpha.collapsible), (3, false, true));
    let backend = &rows[2];
    assert_eq!((backend.companions, backend.collapsible), (1, true));
    let docs = &rows[4];
    assert_eq!((docs.companions, docs.collapsible), (0, false));
}

#[test]
fn a_collapsed_session_hides_its_companions_at_every_depth_and_counts_them() {
    let rows = shown_on("", &["alpha"]);
    assert_eq!(ids(&rows), ["alpha", "docs"]);
    assert_eq!(
        (rows[0].companions, rows[0].collapsed, rows[0].collapsible),
        (3, true, true)
    );
}

#[test]
fn a_collapsed_companion_hides_only_its_own() {
    let rows = shown_on("", &["fw-backend"]);
    assert_eq!(ids(&rows), ["alpha", "fw-admin", "fw-backend", "docs"]);
    assert!(rows[2].collapsed);
    assert!(!rows[0].collapsed);
}

#[test]
fn a_session_without_companions_never_reads_collapsed() {
    let rows = shown_on("", &["docs"]);
    assert!(!rows[4].collapsed);
}

#[test]
fn another_machines_collapsed_session_does_not_count() {
    let other = CollapsedSession {
        machine_id: "nas".to_owned(),
        session_id: "alpha".to_owned(),
    };
    let rows = shown_sessions(MACHINE.to_owned(), family(), String::new(), vec![other]);
    assert_eq!(rows.len(), 5);
}

#[test]
fn the_search_reads_the_name_the_directory_the_context_and_the_status_whatever_the_case() {
    assert_eq!(ids(&shown_on("DOCS", &[])), ["docs"]);
    assert_eq!(ids(&shown_on("install guide", &[])), ["docs"]);
    assert_eq!(ids(&shown_on("done", &[])), ["docs"]);
    assert_eq!(ids(&shown_on("working", &[])), ["alpha"]);
    assert_eq!(ids(&shown_on("/srv", &[])), ["alpha", "fw-backend"]);
}

#[test]
fn every_word_must_match_one_of_the_fields() {
    assert_eq!(ids(&shown_on("docs done", &[])), ["docs"]);
    assert!(shown_on("docs working", &[]).is_empty());
}

#[test]
fn a_matching_companion_keeps_its_family_above_it() {
    let rows = shown_on("api-tests", &[]);
    assert_eq!(ids(&rows), ["alpha", "fw-backend", "api-tests"]);
    // the parents stay for the family, open, with no control while the match holds them so
    assert!(rows[..2].iter().all(|row| !row.collapsed && !row.collapsible));
}

#[test]
fn a_match_inside_a_collapsed_family_opens_it_while_the_search_holds() {
    let rows = shown_on("api", &["alpha", "fw-backend"]);
    assert_eq!(ids(&rows), ["alpha", "fw-backend", "api-tests"]);
    assert!(!rows[0].collapsed);
    let after = shown_on("", &["alpha", "fw-backend"]);
    assert_eq!(ids(&after), ["alpha", "docs"]);
}

#[test]
fn a_collapsed_session_that_matches_itself_stays_collapsed() {
    let rows = shown_on("working", &["alpha"]);
    assert_eq!(ids(&rows), ["alpha"]);
    assert_eq!(
        (rows[0].collapsed, rows[0].collapsible, rows[0].companions),
        (true, true, 3)
    );
}

#[test]
fn a_parent_the_list_does_not_hold_puts_the_session_at_the_top() {
    let sessions = vec![session("orphan", Some("gone")), session("solo", None)];
    let rows = shown_sessions(MACHINE.to_owned(), sessions, String::new(), vec![kept("gone")]);
    assert_eq!(ids(&rows), ["orphan", "solo"]);
}

#[test]
fn a_loop_of_parents_stands_at_the_top_and_hides_nothing() {
    let sessions = vec![
        session("a", Some("b")),
        session("b", Some("a")),
        session("c", Some("a")),
        session("self", Some("self")),
    ];
    let rows = shown_sessions(
        MACHINE.to_owned(),
        sessions,
        String::new(),
        vec![kept("b"), kept("self")],
    );
    assert_eq!(ids(&rows), ["a", "b", "c", "self"]);
    assert_eq!(rows[0].companions, 1);
    assert_eq!(rows[1].companions, 0);
}

#[test]
fn keeping_a_collapse_puts_it_last_and_opening_drops_it() {
    let kept_now = keep_collapsed(vec![kept("a"), kept("b")], kept("a"), true);
    assert_eq!(kept_now, [kept("b"), kept("a")]);
    let opened = keep_collapsed(kept_now, kept("b"), false);
    assert_eq!(opened, [kept("a")]);
    assert_eq!(keep_collapsed(opened.clone(), kept("z"), false), opened);
}

#[test]
fn the_kept_collapses_stop_at_the_newest_ones() {
    let full: Vec<CollapsedSession> = (0..KEPT_COLLAPSED).map(|at| kept(&at.to_string())).collect();
    let after = keep_collapsed(full, kept("new"), true);
    assert_eq!(after.len(), KEPT_COLLAPSED);
    assert_eq!(after.first(), Some(&kept("1")));
    assert_eq!(after.last(), Some(&kept("new")));
}
