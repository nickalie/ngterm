use super::*;

type Named = Order<&'static str>;

/// Sends `paths` with nothing held.
fn sent(paths: &[Path]) -> Named {
    let mut order = Named::default();
    for path in paths {
        assert_eq!(order.admit(*path, "sent"), Some("sent"), "{path:?} of {paths:?}");
    }
    order
}

/// Gives every proof the order wants, and returns for each whether it took a rendering update, with what then went.
fn settle(order: &mut Named) -> Vec<(bool, Vec<&'static str>)> {
    let mut steps = Vec::new();
    while let Some(proof) = order.wanted() {
        order.answered(proof);
        steps.push((proof.rendered, std::iter::from_fn(|| order.release()).collect()));
        assert!(steps.len() < 100, "the order never settles");
    }
    steps
}

#[test]
fn a_key_with_no_click_before_it_goes_at_once() {
    let mut order = sent(&[Path::Hover, Path::Hover, Path::Hover]);
    assert_eq!(order.wanted(), None);
    assert_eq!(order.admit(Path::Key, "down"), Some("down"));
    assert_eq!(order.admit(Path::Key, "up"), Some("up"));
    assert_eq!(settle(&mut order), [(false, vec![]), (false, vec![])]);
}

#[test]
fn what_follows_a_click_waits_until_the_page_answered_the_press_and_the_release() {
    for path in [Path::Key, Path::Direct, Path::Text] {
        let mut order = sent(&[Path::Button, Path::Button]);
        assert_eq!(order.admit(path, "input"), None, "{path:?}");
        assert_eq!(order.release(), None, "{path:?}");
        assert_eq!(
            settle(&mut order)[..2],
            [(false, vec![]), (false, vec!["input"])],
            "{path:?}"
        );
    }
}

#[test]
fn a_press_after_one_move_takes_no_rendering_update() {
    let mut order = sent(&[Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(
        settle(&mut order),
        [(false, vec![]), (false, vec!["key"]), (false, vec![])]
    );
}

#[test]
fn a_press_behind_two_moves_takes_a_rendering_update_however_many_came() {
    for moves in [2, 3, 50] {
        let mut order = sent(&vec![Path::Hover; moves]);
        assert_eq!(order.admit(Path::Button, "press"), Some("press"));
        assert_eq!(order.admit(Path::Key, "key"), None);
        assert_eq!(
            settle(&mut order)[..3],
            [(false, vec![]), (true, vec![]), (false, vec!["key"])],
            "{moves} moves"
        );
    }
}

#[test]
fn a_release_right_after_its_press_comes_when_it_spares_the_page_the_rendering_update() {
    let mut order = sent(&[Path::Hover, Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Button, "release"), None);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(
        settle(&mut order)[..4],
        [
            (false, vec!["release"]),
            (false, vec![]),
            (false, vec![]),
            (false, vec!["key"])
        ]
    );
}

#[test]
fn a_press_asks_for_no_rendering_update_until_a_key_waits_behind_it() {
    let mut order = sent(&[Path::Hover, Path::Hover, Path::Button]);
    let first = order.wanted().expect("the press waits");
    order.answered(first);
    assert_eq!(order.wanted(), None);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert!(order.wanted().is_some_and(|proof| proof.rendered));

    let mut order = sent(&[Path::Hover, Path::Hover, Path::Button]);
    order.answered(first);
    assert_eq!(order.admit(Path::Button, "release"), Some("release"));
    assert!(order.wanted().is_some_and(|proof| !proof.rendered));
}

#[test]
fn a_drag_takes_no_rendering_update_until_the_button_is_up() {
    let mut order = sent(&[Path::Button, Path::Drag, Path::Drag, Path::Button]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert!(settle(&mut order).iter().all(|(rendered, _)| !rendered));

    let mut order = sent(&[Path::Drag, Path::Drag, Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert!(settle(&mut order).iter().any(|(rendered, _)| *rendered));
}

#[test]
fn both_moves_that_can_follow_a_release_count() {
    let mut order = sent(&[Path::Button, Path::Hover, Path::Hover, Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(
        settle(&mut order)[..4],
        [(false, vec![]), (true, vec![]), (true, vec![]), (false, vec!["key"])]
    );
}

#[test]
fn a_key_after_two_quick_clicks_can_wait_for_a_rendering_update() {
    let mut order = sent(&[Path::Button, Path::Button, Path::Hover, Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Button, "release"), None);
    let went: Vec<_> = settle(&mut order).into_iter().flat_map(|(_, went)| went).collect();
    assert_eq!(went, ["release"]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(
        settle(&mut order)[..3],
        [(true, vec![]), (false, vec![]), (false, vec!["key"])]
    );
}

#[test]
fn a_paste_with_its_text_waits_for_the_paste_before_it() {
    let mut order = sent(&[Path::Text]);
    assert_eq!(order.admit(Path::Text, "paste"), None);
    assert_eq!(settle(&mut order), [(false, vec!["paste"]), (false, vec![])]);
}

#[test]
fn a_click_and_a_command_wait_for_the_keys_before_them() {
    for path in [Path::Button, Path::Direct, Path::Text] {
        let mut order = sent(&[Path::Key, Path::Key]);
        assert_eq!(order.admit(path, "input"), None, "{path:?}");
        assert_eq!(
            settle(&mut order)[..2],
            [(false, vec![]), (false, vec!["input"])],
            "{path:?}"
        );
    }
}

#[test]
fn two_clicks_with_keys_between_them_keep_their_order() {
    let mut order = sent(&[Path::Button, Path::Button]);
    for (path, name) in [
        (Path::Key, "a down"),
        (Path::Key, "a up"),
        (Path::Hover, "move"),
        (Path::Button, "press"),
        (Path::Button, "release"),
        (Path::Direct, "paste"),
        (Path::Key, "b down"),
        (Path::Follower, "script"),
    ] {
        assert_eq!(order.admit(path, name), None, "{name}");
    }
    let went: Vec<_> = settle(&mut order).into_iter().flat_map(|(_, went)| went).collect();
    assert_eq!(
        went,
        [
            "a down", "a up", "move", "press", "release", "paste", "b down", "script"
        ]
    );
}

#[test]
fn moves_and_followers_wait_only_behind_held_input() {
    for path in [Path::Hover, Path::Follower] {
        let mut order = sent(&[Path::Button]);
        assert_eq!(order.admit(path, "early"), Some("early"), "{path:?}");
        assert_eq!(order.admit(Path::Key, "key"), None);
        assert_eq!(order.admit(path, "late"), None, "{path:?}");
    }
}

#[test]
fn an_event_sent_after_a_proof_was_asked_for_is_not_proven_by_it() {
    let mut order = sent(&[Path::Button]);
    let proof = order.wanted().expect("the press waits");
    assert_eq!(order.admit(Path::Button, "release"), Some("release"));
    assert_eq!(order.admit(Path::Key, "key"), None);
    order.answered(proof);
    assert_eq!(order.release(), None);
}

#[test]
fn a_lost_web_process_gives_the_held_input_back_and_holds_no_more() {
    let mut order = sent(&[Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(order.admit(Path::Follower, "script"), None);
    assert_eq!(order.clear().collect::<Vec<_>>(), ["key", "script"]);
    assert_eq!(order.wanted(), None);
    assert_eq!(order.admit(Path::Key, "next"), Some("next"));
}

#[test]
fn a_wheel_with_the_button_down_waits_for_the_press_and_the_release_for_the_wheel() {
    let mut order = sent(&[Path::Hover, Path::Button]);
    assert_eq!(order.admit(Path::HeldWheel, "wheel"), None);
    assert_eq!(order.admit(Path::Button, "release"), None);
    assert_eq!(
        settle(&mut order)[..2],
        [(false, vec![]), (false, vec!["wheel", "release"])]
    );
    assert_eq!(order.admit(Path::HeldWheel, "next"), Some("next"));
}

#[test]
fn a_wheel_with_no_button_down_passes_a_click_that_the_page_did_not_answer() {
    let mut order = sent(&[Path::Button, Path::Button]);
    assert_eq!(order.admit(Path::Follower, "wheel"), Some("wheel"));
}

#[test]
fn a_copy_is_pending_until_the_page_answered_its_key_or_its_command() {
    for path in [Path::CopyKey, Path::Copy] {
        let mut order = Named::default();
        assert_eq!(order.pending_copy(), None);
        if path == Path::CopyKey {
            order.admit(Path::Key, "control down");
        }
        assert_eq!(order.admit(path, "copy"), Some("copy"));
        order.admit(Path::Key, "up");
        assert_eq!(order.pending_copy(), Some(1), "{path:?}");
        let mut proofs = 0;
        while order.pending_copy().is_some() {
            let proof = order.wanted().expect("the copy waits");
            order.answered(proof);
            proofs += 1;
        }
        assert!(order.has_copied(1));
        assert_eq!(proofs, if path == Path::CopyKey { 2 } else { 1 }, "{path:?}");
    }
}

#[test]
fn a_held_copy_is_pending_and_a_later_one_does_not_make_an_earlier_one_pending_again() {
    let mut order = sent(&[Path::Button]);
    assert_eq!(order.admit(Path::CopyKey, "one"), None);
    assert_eq!(order.pending_copy(), Some(1));
    assert_eq!(order.admit(Path::CopyKey, "two"), None);
    assert_eq!(order.pending_copy(), Some(2));
    for _ in 0..2 {
        let proof = order.wanted().expect("the click and the first copy wait");
        order.answered(proof);
        while order.release().is_some() {}
    }
    assert!(order.has_copied(1));
    assert!(!order.has_copied(2));
}

#[test]
fn a_lost_web_process_has_no_pending_copy() {
    let mut order = sent(&[Path::CopyKey]);
    assert_eq!(order.clear().count(), 0);
    assert_eq!(order.pending_copy(), None);
    assert!(order.has_copied(1));
    order.admit(Path::CopyKey, "next");
    assert_eq!(order.pending_copy(), Some(2));
}

#[test]
fn what_follows_a_held_paste_waits_with_it() {
    let mut order = Named::default();
    order.hold(Path::Text, "paste");
    assert_eq!(order.next(), Some(&"paste"));
    assert_eq!(order.admit(Path::Key, "key"), None);
    assert_eq!(order.release(), Some("paste"));
    assert_eq!(order.release(), Some("key"));
}
