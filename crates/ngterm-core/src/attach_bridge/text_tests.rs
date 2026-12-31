use super::*;

const PAYLOAD: &str = "411e0061201";

fn channel() -> TextChannel {
    TextChannel::new("connection")
}

/// `reads` as a reader takes them: `<payload>` for each frame, the text between them, and how many bytes it holds.
fn read(reads: &[&[u8]]) -> (String, usize) {
    let channel = channel();
    let (mut out, mut held) = (Vec::new(), Vec::new());
    for read in reads {
        held.extend_from_slice(read);
        while let Some(at) = channel.find(&held, usize::MAX) {
            out.extend(held.drain(..at));
            match channel.scan(&held) {
                Scan::Frame(Kind::Key, payload, length) => {
                    out.extend(format!("<{payload}>").into_bytes());
                    held.drain(..length);
                }
                Scan::Broken(length) => drop(held.drain(..length)),
                Scan::Envelope(_, length) => {
                    out.extend(b"<envelope>");
                    held.drain(..length);
                }
                Scan::Cut(past) => {
                    held.drain(past);
                    break;
                }
            }
        }
        if channel.find(&held, 1) != Some(0) {
            out.append(&mut held);
        }
    }
    (String::from_utf8(out).unwrap(), held.len())
}

#[test]
fn a_frame_is_read_whole_wherever_the_input_is_cut() {
    let text = "é \u{E0B0} \u{FDD1}";
    let frame = channel().frame(Kind::Key, PAYLOAD);
    let sent = [&frame, text.as_bytes(), &frame, b"x"].concat();
    let expected = format!("<{PAYLOAD}>{text}<{PAYLOAD}>x");
    assert_eq!(read(&[&sent]), (expected, 0));
    for cut in 1..frame.len() {
        let (first, rest) = frame.split_at(cut);
        assert_eq!(read(&[first]), (String::new(), cut), "cut at {cut}");
        assert_eq!(read(&[first, rest, b"x"]), (format!("<{PAYLOAD}>x"), 0), "cut at {cut}");
    }
}

#[test]
fn a_frame_is_noncharacters_only() {
    let sent = String::from_utf8(channel().frame(Kind::Key, PAYLOAD)).unwrap();
    assert!(sent.chars().all(|c| ('\u{FDD0}'..='\u{FDEF}').contains(&c)), "{sent:?}");
}

#[test]
fn noncharacters_without_the_tag_of_the_connection_are_text() {
    let frame = String::from_utf8(channel().frame(Kind::Key, PAYLOAD)).unwrap();
    let cut_tag: String = frame.chars().take(8).collect();
    let other = String::from_utf8(TextChannel::new("another").frame(Kind::Key, PAYLOAD)).unwrap();
    for text in [other, format!("{cut_tag}."), frame.chars().skip(1).collect()] {
        assert_eq!(read(&[text.as_bytes()]), (text, 0));
    }
}

#[test]
fn a_frame_that_breaks_off_is_dropped_and_what_follows_is_read() {
    let frame = channel().frame(Kind::Key, PAYLOAD);
    for cut in (channel().head.len()..frame.len()).step_by(UNIT) {
        let sent = [&frame[..cut], b"x", &frame].concat();
        assert_eq!(read(&[&sent]), (format!("x<{PAYLOAD}>"), 0), "cut at {cut}");
        let sent = [&frame[..cut], frame.as_slice()].concat();
        assert_eq!(read(&[&sent]), (format!("<{PAYLOAD}>"), 0), "cut at {cut}");
    }
}

#[test]
fn a_frame_that_is_too_long_is_dropped_and_never_held_whole() {
    let long = channel().frame(Kind::Key, &"7".repeat(10_000));
    assert_eq!(read(&[&long, b"x"]), ("x".to_owned(), 0));
    let reads: Vec<&[u8]> = long.chunks(100).collect();
    let (text, held) = read(&reads[..reads.len() - 1]);
    assert_eq!(text, "");
    assert!(held < 100, "{held} bytes held");
    assert_eq!(read(&[reads, vec![b"x"]].concat()), ("x".to_owned(), 0));
}

#[test]
fn a_frame_of_an_unknown_kind_is_dropped() {
    let known = String::from_utf8(channel().frame(Kind::Key, PAYLOAD)).unwrap();
    let mut chars: Vec<char> = known.chars().collect();
    chars[9] = '\u{FDD9}';
    let unknown: String = chars.into_iter().collect();
    assert_eq!(read(&[format!("a{unknown}b").as_bytes()]), ("ab".to_owned(), 0));
}

#[test]
fn the_start_of_an_envelope_is_found_wherever_the_input_is_cut() {
    let sent = channel().envelope(b"{}");
    let start = sent.len() - 3 * UNIT;
    for cut in 0..=start {
        let (text, held) = read(&[b"a", &sent[..cut], &sent[cut..start], b"b"]);
        assert_eq!((text.as_str(), held), ("a<envelope>b", 0), "cut at {cut}");
    }
}
