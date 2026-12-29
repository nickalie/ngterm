use super::super::text::Scan;
use super::*;

#[test]
fn a_record_comes_back_from_its_frame() {
    let channel = TextChannel::new("connection");
    for record in [
        b"\x1b[65;30;97;1;0;1_".as_slice(),
        b"\x1b[38;72;0;0;256;1_",
        // the largest and the smallest value of each field
        b"\x1b[255;255;65535;1;511;1_",
        b"\x1b[0;0;0;0;0;1_",
    ] {
        let frame = frames(&channel, record).unwrap();
        let Scan::Frame(Kind::Key, payload, length) = channel.scan(&frame) else {
            panic!("{frame:?}");
        };
        assert_eq!(length, frame.len());
        assert_eq!(KeyRecord::of_payload(&payload).unwrap().sequence(), record);
        assert_eq!(frames(&channel, &record.repeat(2)), Some(frame.repeat(2)));
    }
}

#[test]
fn a_malformed_payload_is_no_record() {
    for payload in ["", "411e006120", "411e00612011", "411e0061fff"] {
        assert_eq!(KeyRecord::of_payload(payload), None, "{payload}");
    }
}

#[test]
fn only_whole_key_sequences_are_framed() {
    let channel = TextChannel::new("connection");
    for other in [
        b"".as_slice(),
        b"a",
        b"\x1b[A",
        b"\x1b[65;30;97;1;0;1_a",
        b"\x1b[65;30;97;1;0_",
        b"\x1b[65;30;97;1;0;2_",
        b"\x1b[65;30;97;1;0;1;1_",
        b"\x1b[65;30;97;2;0;1_",
        b"\x1b[256;30;97;1;0;1_",
        b"\x1b[65;30;97;1;512;1_",
        b"\xff",
    ] {
        assert_eq!(frames(&channel, other), None, "{other:?}");
    }
}
