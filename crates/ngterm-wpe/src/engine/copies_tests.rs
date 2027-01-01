use super::*;

const A: ViewId = ViewId::from_raw(1);
const B: ViewId = ViewId::from_raw(2);
const C: ViewId = ViewId::from_raw(3);

/// The text that the paste of `handed` brings.
fn pasted(handed: &HandedText) -> &str {
    handed.turn.copied().unwrap_or(&handed.text)
}

fn change(uses: &mut Uses, text: &str) {
    uses.changed(Content {
        text: text.into(),
        html: Some(format!("<b>{text}</b>").into()),
    });
}

fn paste(uses: &mut Uses, view: ViewId, desktop: &str) -> HandedText {
    let handed = uses.hand_over(desktop.to_owned());
    uses.ask(view, false);
    handed
}

/// `view` makes the copy that it was asked for. Returns whether that was older than one that is made.
fn make(uses: &mut Uses, view: ViewId, text: &str) -> bool {
    change(uses, text);
    uses.answered(view)
}

#[test]
fn a_paste_with_no_copy_before_it_goes_at_once_with_the_text_of_the_desktop() {
    let mut uses = Uses::default();
    let first = paste(&mut uses, A, "one");
    let second = paste(&mut uses, B, "two");
    assert!(
        first.turn.has_come() && second.turn.has_come(),
        "a paste waits for no paste"
    );
    assert_eq!((pasted(&first), pasted(&second)), ("one", "two"));
}

#[test]
fn a_paste_waits_for_the_copy_before_it_and_no_later_change_replaces_its_text() {
    let mut uses = Uses::default();
    assert!(uses.copy(A).has_come());
    let handed = paste(&mut uses, B, "OLD");
    assert!(!handed.turn.has_come());
    change(&mut uses, "by a script");
    make(&mut uses, A, "new");
    assert!(handed.turn.has_come());
    change(&mut uses, "later");
    assert_eq!(pasted(&handed), "new");
}

#[test]
fn the_clipboard_keeps_the_text_of_each_paste_until_its_page_answers() {
    for view in [A, B] {
        super::paste(view);
        super::pasting(view, &"one".into());
    }
    assert!(super::copy(C).has_come(), "a copy waits for no paste");
    super::answered(B);
    assert_eq!(text_of_the_paste().as_deref(), Some("one"), "A did not answer");
    super::ended(A);
    assert_eq!(text_of_the_paste(), None);
    super::ended(C);
}

#[test]
fn copies_of_two_pages_go_one_after_the_other_and_the_last_one_is_pasted() {
    let mut uses = Uses::default();
    uses.copy(A);
    let turn = uses.copy(B);
    assert!(!turn.has_come());
    assert!(uses.copy(A).earlier.iter().all(|earlier| earlier.view == B));
    let handed = paste(&mut uses, C, "OLD");
    make(&mut uses, A, "first");
    assert!(turn.has_come());
    make(&mut uses, B, "second");
    assert!(!handed.turn.has_come());
    uses.answered(A);
    assert!(handed.turn.has_come(), "the last copy had nothing to copy");
    assert_eq!(pasted(&handed), "second");
}

#[test]
fn a_paste_does_not_wait_for_a_copy_older_than_one_that_is_made() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(B);
    make(&mut uses, B, "newer");
    let handed = paste(&mut uses, C, "OLD");
    assert!(handed.turn.has_come());
    make(&mut uses, A, "older");
    assert_eq!(pasted(&handed), "newer");
}

#[test]
fn a_late_copy_gives_the_clipboard_back_to_what_came_before_it() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(C);
    uses.copy(B);
    assert!(!make(&mut uses, B, "newer"));
    change(&mut uses, "by a script");
    for late in [A, C] {
        assert!(make(&mut uses, late, "older"));
        let back = uses.take_back().unwrap();
        assert_eq!(
            (&*back.text, back.html.as_deref()),
            ("by a script", Some("<b>by a script</b>"))
        );
        assert_eq!(pasted(&uses.hand_over("OLD".to_owned())), "by a script");
    }
    uses.copy(A);
    assert!(!make(&mut uses, A, "newest"), "the next copy is not late");
}

#[test]
fn a_paste_that_waited_for_two_copies_goes_with_the_newer_one_when_that_is_made() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(B);
    let handed = paste(&mut uses, C, "OLD");
    make(&mut uses, B, "newer");
    assert!(handed.turn.has_come());
    make(&mut uses, A, "older");
    assert_eq!(pasted(&handed), "newer");
}

#[test]
fn a_text_that_has_the_newer_copy_does_not_lose_to_the_older_one() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(B);
    change(&mut uses, "newer");
    let handed = paste(&mut uses, C, "OLD");
    uses.answered(B);
    make(&mut uses, A, "older");
    assert_eq!(pasted(&handed), "newer");
}

#[test]
fn a_copy_that_found_nothing_leaves_the_text_that_an_earlier_page_copied_alone() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(B);
    make(&mut uses, B, "text of B");
    let turn = uses.copy(C);
    let handed = paste(&mut uses, C, "OLD");
    assert!(!uses.answered(A), "the change is not of A");
    uses.answered(C);
    assert_eq!((pasted(&handed), turn.copied()), ("text of B", None));
}

#[test]
fn a_text_from_before_the_desktop_had_the_copy_loses_to_it() {
    let mut uses = Uses::default();
    uses.copy(A);
    make(&mut uses, A, "new");
    assert_eq!(pasted(&uses.hand_over("OLD".to_owned())), "new");
    uses.on_the_way -= 1;
    assert_eq!(
        pasted(&uses.hand_over("of another program".to_owned())),
        "of another program"
    );
}

#[test]
fn a_text_from_after_the_desktop_had_the_copy_wins_also_before_the_page_answers() {
    let mut uses = Uses::default();
    uses.copy(A);
    change(&mut uses, "new");
    uses.on_the_way -= 1;
    let handed = paste(&mut uses, B, "of another program");
    uses.answered(A);
    assert_eq!(pasted(&handed), "of another program");
}

#[test]
fn a_page_that_hangs_holds_a_copy_for_less_time_than_a_paste() {
    let mut uses = Uses::default();
    uses.copy(A);
    let copy = uses.copy(B);
    let handed = uses.hand_over("OLD".to_owned());
    let asked = Instant::now();
    assert!(!copy.has_come() && !handed.turn.has_come());
    assert_eq!(copy.ends(asked + COPY_LIMIT), None);
    assert!(handed.turn.ends(asked + COPY_LIMIT).is_some());
    assert_eq!(handed.turn.ends(asked + PASTE_LIMIT), None);
    assert_eq!(pasted(&handed), "OLD");
}

#[test]
fn a_page_that_goes_ends_each_wait_for_it() {
    super::copy(A);
    super::copy(A);
    let handed = super::hand_over("OLD".to_owned());
    assert!(!handed.turn.has_come());
    super::ended(A);
    assert!(handed.turn.has_come());
    assert_eq!(pasted(&handed), "OLD");
}
