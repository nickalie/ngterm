use super::super::{Scan, TextChannel};
use super::*;

fn channel() -> TextChannel {
    TextChannel::new("connection")
}

/// The frame of `payload` after its start.
fn body_of(payload: &[u8]) -> Vec<u8> {
    let frame = channel().envelope(payload);
    let Scan::Envelope(_, start) = channel().scan(&frame) else {
        panic!("no start of an envelope")
    };
    frame[start..].to_vec()
}

/// Every byte value, at each of the three places.
fn payload() -> Vec<u8> {
    (0..=255).cycle().take(3 * 256).collect()
}

#[test]
fn a_payload_is_read_whole_wherever_the_input_is_cut() {
    let sent = body_of(&payload());
    for cut in 0..=sent.len() {
        let mut body = Body::default();
        let Progress::More(taken) = body.read(&sent[..cut]) else {
            assert_eq!(cut, sent.len());
            continue;
        };
        assert!(cut - taken < UNIT, "cut at {cut}");
        assert_eq!(
            body.read(&[&sent[taken..], b"x"].concat()),
            Progress::End(sent.len() - taken, Some(payload())),
            "cut at {cut}"
        );
    }
}

#[test]
fn spaces_fill_a_payload_that_ends_inside_three_bytes() {
    for (payload, read) in [
        ("", ""),
        ("a", "a  "),
        ("ab", "ab "),
        ("abc", "abc"),
        ("abcd", "abcd  "),
    ] {
        let sent = body_of(payload.as_bytes());
        let end = Progress::End(sent.len(), Some(read.as_bytes().to_vec()));
        assert_eq!(Body::default().read(&sent), end);
    }
}

#[test]
fn a_payload_has_two_characters_of_the_private_use_area_for_three_bytes() {
    let sent = String::from_utf8(body_of(&payload())).unwrap();
    let characters: Vec<char> = sent.chars().collect();
    let (end, packed) = characters.split_last().unwrap();
    assert_eq!((*end, packed.len()), (END, 2 * 256));
    assert!(packed.iter().all(|c| ('\u{E000}'..='\u{EFFF}').contains(c)));
}

#[test]
fn any_other_input_breaks_a_payload_off_and_is_left_to_its_reader() {
    let sent = body_of(b"abcabc");
    let whole = sent.len() - UNIT;
    for other in ["ls\r", "\x03", "\x1b[A", "é", "日", "\u{F000}", "\u{FDE0}", "\u{1F600}"] {
        for cut in (0..=whole).step_by(UNIT) {
            let input = [&sent[..cut], other.as_bytes()].concat();
            assert_eq!(
                Body::default().read(&input),
                Progress::Broken(cut),
                "{other:?} at {cut}"
            );
        }
        // inside a character, whose start is no input of the user
        for cut in (1..whole).filter(|cut| cut % UNIT != 0) {
            let input = [&sent[..cut], other.as_bytes()].concat();
            let broken = Progress::Broken(cut);
            assert_eq!(Body::default().read(&input), broken, "{other:?} at {cut}");
        }
    }
}

#[test]
fn a_payload_without_its_last_character_is_malformed() {
    let sent = body_of(b"abc");
    let cut = [&sent[..UNIT], &sent[2 * UNIT..]].concat();
    assert_eq!(Body::default().read(&cut), Progress::End(cut.len(), None));
}

#[test]
fn a_payload_past_the_limit_is_read_to_its_end_and_not_kept() {
    let part = packed(&vec![b'a'; 3 << 20]);
    let mut body = Body::default();
    let mut most = 0;
    for _ in 0..=LIMIT / (3 << 20) {
        assert_eq!(body.read(&part), Progress::More(part.len()));
        most = most.max(body.bytes.len());
    }
    assert!(most <= LIMIT && body.bytes.is_empty(), "{most} bytes held");
    assert_eq!(body.read(END.to_string().as_bytes()), Progress::End(UNIT, None));
}
