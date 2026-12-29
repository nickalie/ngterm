use super::*;

#[test]
fn only_an_https_address_makes_a_relay() {
    let cases = [
        (None, None),
        (Some(""), None),
        (Some("https://"), None),
        (Some("http://push.example.com"), None),
        (Some("https://push.example.com"), Some("https://push.example.com")),
        (Some(" https://push.example.com/ "), Some("https://push.example.com")),
    ];
    for (built, expected) in cases {
        assert_eq!(usable_address(built), expected, "{built:?}");
    }
}

#[test]
fn a_name_is_cut_to_what_the_relay_takes() {
    let family = "👨‍👩‍👧";
    let units = family.encode_utf16().count();
    let cases = [
        ("build", "build".to_owned()),
        ("a\nb\u{7}c", "a b c".to_owned()),
        ("a\r\nb", "a b".to_owned()),
        ("  \t ", "ngterm".to_owned()),
        ("", "ngterm".to_owned()),
        (&"x".repeat(65), "x".repeat(64)),
        (&family.repeat(20), family.repeat(64 / units)),
    ];
    for (name, expected) in cases {
        assert_eq!(clipped(name), expected, "{name:?}");
    }
}

#[test]
fn an_alert_has_the_names_of_the_relay_and_no_absent_question() {
    let alert = Alert {
        registration: "reg_1".to_owned(),
        host_name: "studio".to_owned(),
        session_name: "build".to_owned(),
        window: Uuid::from_u128(0xA),
        session: Uuid::from_u128(0xB),
        pane: Uuid::from_u128(0xC),
        question: None,
        expires_in: 600,
    };
    let id = |digit: &str| format!("00000000-0000-0000-0000-00000000000{digit}");
    let mut expected = serde_json::json!({
        "registration": "reg_1", "hostName": "studio", "sessionName": "build",
        "window": id("a"), "session": id("b"), "pane": id("c"), "expiresIn": 600,
    });
    assert_eq!(serde_json::to_value(&alert).unwrap(), expected);
    expected["question"] = "q-1".into();
    let asked = Alert {
        question: Some("q-1".to_owned()),
        ..alert
    };
    assert_eq!(serde_json::to_value(&asked).unwrap(), expected);
}
