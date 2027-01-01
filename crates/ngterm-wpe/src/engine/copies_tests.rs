use super::*;

const A: ViewId = ViewId::from_raw(1);
const B: ViewId = ViewId::from_raw(2);
const C: ViewId = ViewId::from_raw(3);

/// The text that the paste of `handed` brings.
fn pasted(handed: &HandedText) -> &str {
    handed.turn.copied().unwrap_or(&handed.text)
}

fn paste(uses: &mut Uses, view: ViewId, desktop: &str) -> HandedText {
    let handed = uses.hand_over(desktop.to_owned());
    uses.ask(view, false);
    handed
}

/// `view` makes the copy that it was asked for.
fn make(uses: &mut Uses, view: ViewId, text: &str) {
    uses.changed(text);
    assert!(uses.answered(view));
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
    uses.changed("by a script");
    make(&mut uses, A, "new");
    assert!(handed.turn.has_come());
    uses.changed("later");
    assert_eq!(pasted(&handed), "new");
}

#[test]
fn a_copy_after_a_paste_does_not_change_its_text() {
    let mut uses = Uses::default();
    let handed = paste(&mut uses, A, "one");
    let turn = uses.copy(B);
    assert!(!turn.has_come(), "the page of the paste did not read the clipboard yet");
    assert!(uses.answered(A));
    assert!(turn.has_come());
    make(&mut uses, B, "two");
    assert_eq!(pasted(&handed), "one");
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
    assert!(uses.answered(A), "the last copy had nothing to copy");
    assert!(handed.turn.has_come());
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
fn a_copy_that_found_nothing_leaves_the_text_that_an_earlier_page_copied_alone() {
    let mut uses = Uses::default();
    uses.copy(A);
    uses.copy(B);
    make(&mut uses, B, "text of B");
    let turn = uses.copy(C);
    let handed = paste(&mut uses, C, "OLD");
    assert!(uses.answered(A));
    assert!(uses.answered(C));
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
    uses.changed("new");
    uses.on_the_way -= 1;
    let handed = paste(&mut uses, B, "of another program");
    assert!(uses.answered(A));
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
