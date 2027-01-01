use ngterm_core::phones::PairingCode;
use ngterm_core::phones::invite::Seed;

use super::*;

pub(crate) const LISTED: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

pub(crate) fn code(confirm: bool) -> PairingCode {
    PairingCode {
        host: "box.tailnet.example".to_owned(),
        port: 2222,
        user: "nick".to_owned(),
        fingerprints: vec![LISTED.to_owned()],
        invite_seed: Some(Seed::new([7; 32])),
        confirm,
    }
}

pub(crate) fn request(code: &PairingCode) -> PairingRequest {
    PairingRequest {
        machine_id: "m1".to_owned(),
        code: code.url(),
        key_id: "key".to_owned(),
        device_name: "Nick's phone".to_owned(),
        machines: Vec::new(),
    }
}

#[test]
fn a_code_is_read_without_its_key_and_other_text_is_no_code() {
    let code = code(true);
    let offer = read_pairing_code(code.url()).unwrap();
    assert_eq!(
        offer,
        PairingOffer {
            host: "box.tailnet.example".to_owned(),
            port: 2222,
            user: "nick".to_owned(),
            fingerprints: vec![LISTED.to_owned()],
            confirms: true,
        }
    );
    for text in ["", "https://example.com", "ngterm://session/1", "ngterm://host?h=box"] {
        assert_eq!(read_pairing_code(text.to_owned()), None, "{text}");
    }
}

#[test]
fn a_printed_request_does_not_show_its_code() {
    let request = request(&code(false));
    let printed = format!("{request:?}");
    assert!(printed.contains("m1"), "{printed}");
    assert!(!printed.contains("ngterm://") && !printed.contains(LISTED), "{printed}");
}

#[test]
fn only_the_first_six_digits_count_and_a_split_line_is_joined() {
    let mut replies = Replies::default();
    assert_eq!(replies.take(b"{\"confirm\":\"12"), None);
    assert_eq!(replies.take(b"3456\",\"expires\":9}\n"), Some("123456".to_owned()));
    assert_eq!(replies.take(b"{\"confirm\":\"654321\"}\n"), None);
    assert!(!replies.declined);
    assert_eq!(replies.take(b"{\"added\":false,\"confirmed\":false}\n"), None);
    assert!(replies.declined);
}

#[test]
fn digits_of_another_form_are_not_shown() {
    for digits in ["12345", "1234567", "12345a", "\u{661}\u{662}\u{663}", ""] {
        let mut replies = Replies::default();
        let line = format!("{}\n", serde_json::json!({ "confirm": digits }));
        assert_eq!(replies.take(line.as_bytes()), None, "{digits}");
        assert!(!replies.digits);
    }
}

#[test]
fn a_machine_is_named_by_its_first_label_or_its_address() {
    for (host, name) in [
        ("box.tailnet.example", "box"),
        ("box", "box"),
        ("192.168.1.5", "192.168.1.5"),
        ("fd7a::1", "fd7a::1"),
    ] {
        assert_eq!(label(host), name);
    }
}

#[test]
fn a_machine_is_the_same_by_host_port_and_user() {
    let code = code(false);
    let saved = Machine {
        label: "work".to_owned(),
        host: "BOX.tailnet.example".to_owned(),
        ..paired_machine(&request(&code), &code)
    };
    assert_eq!(duplicate(std::slice::from_ref(&saved), &code), Some("work".to_owned()));
    for other in [
        Machine {
            port: 22,
            ..saved.clone()
        },
        Machine {
            user: "root".to_owned(),
            ..saved.clone()
        },
        Machine {
            host: "other".to_owned(),
            ..saved
        },
    ] {
        assert_eq!(duplicate(&[other], &code), None);
    }
}
