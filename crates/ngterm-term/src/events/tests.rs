use super::*;
use crate::Progress;

fn title(text: &str) -> PaneEvent {
    PaneEvent::Title(text.to_owned())
}

fn pwd(path: &str) -> PaneEvent {
    PaneEvent::Pwd(format!("file://localhost{path}"))
}

fn notification(body: &str) -> PaneEvent {
    PaneEvent::Notification {
        title: String::new(),
        body: body.to_owned(),
    }
}

fn queued(events: impl IntoIterator<Item = PaneEvent>) -> Vec<PaneEvent> {
    let mut queue = EventQueue::default();
    events.into_iter().for_each(|event| queue.push(event));
    queue.take(usize::MAX).0
}

/// The directory and the title a pane shows after `events`, one by one: a title that equals the directory is dropped
/// (`Session::report_title`), and so is the directory of a host that is not `localhost`.
fn shown(events: &[PaneEvent]) -> (String, Option<String>) {
    let (mut directory, mut shown) = ("/start".to_owned(), None);
    for event in events {
        match event {
            PaneEvent::Pwd(raw) => directory = pwd::reported_path(raw, "localhost").unwrap_or(directory),
            PaneEvent::Title(title) if sanitized(title) != directory => shown = Some(sanitized(title)),
            _ => {}
        }
    }
    (directory, shown)
}

#[test]
fn a_flood_of_titles_and_directories_leaves_the_last_of_each() {
    let flood = (0..100_000).flat_map(|n| [pwd(&format!("/d{n}")), title(&format!("title {n}"))]);
    assert_eq!(queued(flood), [pwd("/d99999"), title("title 99999")]);
}

#[test]
fn a_report_stays_behind_an_event_that_reads_it() {
    let events = [
        title("one"),
        pwd("/one"),
        notification("done"),
        title("two"),
        pwd("/two"),
        title("ngterm-live-role;n1:leader:1"),
        title("three"),
    ];
    assert_eq!(queued(events.clone()), events);
}

#[test]
fn a_title_that_is_the_directory_keeps_the_title_before_it() {
    assert_eq!(
        queued([title("vim"), title("/start"), title("/start")]),
        [title("vim"), title("/start")]
    );
    assert_eq!(
        queued([title("/a"), title("vim"), title("/b"), title("/c")]),
        [title("/b"), title("/c")]
    );
    assert_eq!(queued([title("/a"), title("/b"), title("vim")]), [title("vim")]);
}

#[test]
fn a_directory_of_another_host_does_not_replace_one_of_this_machine() {
    let foreign = |n: u32| PaneEvent::Pwd(format!("file://elsewhere/d{n}"));
    assert_eq!(queued([pwd("/a"), foreign(1), foreign(2)]), [pwd("/a"), foreign(2)]);
    assert_eq!(
        queued([foreign(1), pwd("/a"), PaneEvent::Pwd(String::new())]),
        [PaneEvent::Pwd(String::new())]
    );
}

/// Every sequence of five reports out of those that act on each other shows the same merged and one by one.
#[test]
fn the_merged_reports_show_what_all_of_them_show() {
    let reports = [
        title("vim"),
        title("/a"),
        title("/a\u{1}"),
        title("/start"),
        title(""),
        pwd("/a"),
        pwd("/start"),
        PaneEvent::Pwd("file://elsewhere/a".to_owned()),
        PaneEvent::Pwd(String::new()),
    ];
    let count = reports.len();
    for sequence in 0..count.pow(5) {
        let events: Vec<PaneEvent> = (0..5)
            .map(|place| reports[sequence / count.pow(place) % count].clone())
            .collect();
        assert_eq!(shown(&queued(events.clone())), shown(&events), "{events:?}");
    }
}

#[test]
fn progress_keeps_each_state_change_and_the_last_percent() {
    let progress = |progress| PaneEvent::Progress(progress);
    assert_eq!(
        queued([
            progress(Progress::Set(1)),
            title("one"),
            progress(Progress::Set(2)),
            progress(Progress::Remove),
            progress(Progress::Set(3)),
            progress(Progress::Set(4)),
        ]),
        [
            title("one"),
            progress(Progress::Set(2)),
            progress(Progress::Remove),
            progress(Progress::Set(4)),
        ]
    );
}

#[test]
fn a_bell_joins_the_one_that_waits() {
    assert_eq!(
        queued([
            PaneEvent::Bell,
            title("one"),
            PaneEvent::Bell,
            notification("done"),
            PaneEvent::Bell
        ]),
        [PaneEvent::Bell, title("one"), notification("done"), PaneEvent::Bell]
    );
}

#[test]
fn what_does_not_merge_is_taken_in_batches_and_in_order() {
    let mut queue = EventQueue::default();
    let events: Vec<PaneEvent> = (0..=BATCH).map(|n| notification(&n.to_string())).collect();
    events[..BATCH - 1].iter().cloned().for_each(|event| queue.push(event));
    assert!(!queue.is_full());
    events[BATCH - 1..].iter().cloned().for_each(|event| queue.push(event));
    assert!(queue.is_full());
    assert_eq!(queue.take(BATCH), (events[..BATCH].to_vec(), true));
    assert_eq!(queue.take(BATCH), (events[BATCH..].to_vec(), false));
}
