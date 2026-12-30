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
        status_since_ms: None,
        waits: false,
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
        None,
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
    let rows = shown_sessions(MACHINE.to_owned(), family(), String::new(), vec![other], None);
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
    let rows = shown_sessions(MACHINE.to_owned(), sessions, String::new(), vec![kept("gone")], None);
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
        None,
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

fn recent(sessions: Vec<ListedSession>, query: &str) -> Vec<String> {
    let rows = shown_sessions(MACHINE.to_owned(), sessions, query.to_owned(), Vec::new(), Some(100));
    rows.into_iter().map(|row| row.id).collect()
}

/// Upstream's `SessionListTests`: the recent filter.
#[test]
fn the_recent_filter_keeps_the_busy_the_waiting_and_the_lately_changed() {
    let since = |id: &str, at| ListedSession {
        status_since_ms: at,
        ..session(id, None)
    };
    let sessions = vec![
        ListedSession {
            status: Some("active".to_owned()),
            ..session("busy", None)
        },
        ListedSession {
            waits: true,
            ..session("asks", None)
        },
        since("at", Some(100)),
        since("before", Some(99)),
        since("unknown", None),
    ];
    assert_eq!(recent(sessions.clone(), ""), ["busy", "asks", "at"]);
    assert_eq!(recent(sessions, "b"), ["busy"], "the search holds too");
}

#[test]
fn a_companion_that_the_recent_filter_keeps_keeps_its_parents() {
    let sessions = vec![
        session("parent", None),
        ListedSession {
            waits: true,
            ..session("child", Some("parent"))
        },
        session("other", Some("parent")),
        session("quiet", None),
    ];
    assert_eq!(recent(sessions, ""), ["parent", "child"]);
}

fn row(id: &str, window: &str, status: Option<&str>) -> RemoteSession {
    RemoteSession {
        id: id.to_owned(),
        name: format!("{id} name"),
        window_name: format!("{window} name"),
        workspace_name: "work".to_owned(),
        context: None,
        cwd: "/repo".to_owned(),
        status: status.map(str::to_owned),
        status_color: None,
        status_shape: None,
        parent: None,
        pane_count: 1,
        split_axis: None,
        peer: None,
        ended: false,
        page: None,
        scratch: None,
        workspace_root: false,
        window_id: Some(window.to_owned()),
        status_blink: None,
        status_since_ms: None,
        status_timed: false,
        question: None,
        stale: false,
    }
}

fn machine(id: &str, sessions: Vec<RemoteSession>) -> MachineSessions {
    MachineSessions {
        machine_id: id.to_owned(),
        machine_label: format!("{id} label"),
        sessions,
    }
}

/// Upstream's `SessionListTests`: needs-you.
#[test]
fn the_sessions_that_wait_are_listed_from_all_machines() {
    let question = crate::questions::HeldQuestion::from(&crate::questions::tests::question("q1"));
    let waiting = waiting_sessions(vec![
        machine(
            "desk",
            vec![
                row("parent", "w1", Some("active")),
                RemoteSession {
                    parent: Some("parent".to_owned()),
                    question: Some(question),
                    ..row("child", "w1", None)
                },
                row("done", "w2", Some("completed")),
                RemoteSession {
                    ended: true,
                    ..row("ended", "w2", Some("blocked"))
                },
            ],
        ),
        machine("server", vec![row("api", "", Some("blocked"))]),
    ]);
    let listed: Vec<_> = waiting
        .iter()
        .map(|row| {
            (
                row.machine_id.as_str(),
                row.session.id.as_str(),
                row.parent_name.as_deref(),
                row.window_name.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("desk", "child", Some("parent name"), Some("w1 name")),
            ("server", "api", None, None),
        ]
    );
    assert_eq!(waiting[1].machine_label, "server label");
    assert!(session_waits(waiting[0].session.clone()));
    assert!(!session_waits(row("idle", "w1", None)));
}

#[test]
fn a_row_that_no_listing_has_yet_is_no_second_window() {
    let unlisted = |id: &str, window: Option<&str>| RemoteSession {
        window_id: window.map(str::to_owned),
        window_name: String::new(),
        ..row(id, "w1", Some("blocked"))
    };
    let names = |sessions| -> Vec<Option<String>> {
        waiting_sessions(vec![machine("server", sessions)])
            .into_iter()
            .map(|row| row.window_name)
            .collect()
    };
    let listed = || row("listed", "w1", Some("blocked"));
    assert_eq!(
        names(vec![listed(), unlisted("new", None), unlisted("blank", Some(""))]),
        [None, None, None]
    );
    assert_eq!(
        names(vec![
            listed(),
            unlisted("new", None),
            row("other", "w2", Some("blocked"))
        ]),
        [Some("w1 name".to_owned()), None, Some("w2 name".to_owned())]
    );
}
