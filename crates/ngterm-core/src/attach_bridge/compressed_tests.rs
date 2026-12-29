use super::super::VERSION;
use super::*;
use crate::clipboard_wire::ClipboardPaste;

fn paste(data: &[&[u8]]) -> Envelope {
    let contents = data.iter().map(|data| ClipboardRepresentation {
        mime: "text/plain".into(),
        data: data.to_vec(),
    });
    Envelope {
        version: VERSION,
        nonce: "connection".into(),
        message: Message::Paste(ClipboardPaste {
            bridge: None,
            contents: contents.collect(),
            text_source: true,
            selection: "c".into(),
            allow_unsafe: false,
        }),
    }
}

/// Bytes that no compressor makes smaller (xorshift).
fn noise(size: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()[0]
    })
    .take(size)
    .collect()
}

fn stream_of(plain: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(plain).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn an_envelope_comes_back_whole_with_the_fill_of_its_frame_after_it() {
    let lines = "line \u{1F600}\n".repeat(1000);
    let reply = Envelope {
        message: Message::Reply {
            id: 1,
            epoch: 2,
            reply: DelegatedReply::ClipboardMime {
                contents: vec![ClipboardRepresentation {
                    mime: "image/png".into(),
                    data: noise(5000),
                }],
                available: vec!["image/png".into()],
                remember: false,
                status: crate::clipboard_wire::ClipboardStatus::Success,
            },
        },
        ..paste(&[])
    };
    let hello = Envelope {
        message: Message::Hello,
        ..paste(&[])
    };
    let pastes = [
        paste(&[]),
        paste(&[b""]),
        paste(&[lines.as_bytes(), b"", b"\n\0\xFF"]),
        paste(&[&noise(100_000)]),
    ];
    for envelope in pastes.into_iter().chain([reply, hello]) {
        let stream = compress(&envelope).unwrap();
        for fill in ["", " ", "  "] {
            let filled = [&stream, fill.as_bytes()].concat();
            assert!(decompress(&filled, LIMIT).as_ref() == Some(&envelope), "{fill:?}");
        }
    }
}

#[test]
fn a_text_gets_shorter_and_data_without_repeats_no_longer() {
    let text = "    let value = other.value();\n".repeat(1000);
    assert!(compress(&paste(&[text.as_bytes()])).unwrap().len() < text.len() / 20);
    let noise = noise(100_000);
    assert!(compress(&paste(&[&noise])).unwrap().len() < noise.len() + 500);
}

#[test]
fn a_damaged_stream_never_gives_another_envelope() {
    let sent = paste(&[b"some text, some text", &noise(300)]);
    let stream = compress(&sent).unwrap();
    for cut in 0..stream.len() {
        assert_eq!(decompress(&stream[..cut], LIMIT), None, "cut at {cut}");
    }
    let mut harmless = Vec::new();
    for at in 0..stream.len() {
        for bit in 0..8 {
            let mut damaged = stream.clone();
            damaged[at] ^= 1 << bit;
            if let Some(read) = decompress(&damaged, LIMIT) {
                assert!(read == sent, "bit {bit} of byte {at}");
                harmless.push(at);
            }
        }
    }
    // deflate ends inside a byte, whose last bits say nothing; the checksum of four bytes follows it
    let end = stream.len() - 5;
    assert!(
        harmless.len() < 8 && harmless.iter().all(|at| *at == end),
        "{harmless:?}"
    );
}

#[test]
fn sizes_that_do_not_match_the_data_give_no_envelope() {
    let with = |contents: usize, sizes: &str, data: &str| {
        let empty: Vec<&[u8]> = vec![b""; contents];
        let envelope = serde_json::to_string(&paste(&empty)).unwrap();
        let plain = format!("{{\"envelope\":{envelope},\"sizes\":{sizes}}}\n{data}");
        decompress(&stream_of(plain.as_bytes()), LIMIT)
    };
    assert_eq!(with(1, "[3]", "abc"), Some(paste(&[b"abc"])));
    let most = usize::MAX;
    for (contents, sizes, data) in [
        (1, "[4]".to_owned(), "abc"),
        (1, "[2]".to_owned(), "abc"),
        (1, "[]".to_owned(), ""),
        (1, "[1,2]".to_owned(), "abc"),
        (2, format!("[{most},{most}]"), "abc"),
        (1, "[-1]".to_owned(), "abc"),
    ] {
        assert_eq!(with(contents, &sizes, data), None, "{sizes}");
    }
    assert_eq!(decompress(&stream_of(b"no line end"), LIMIT), None);
}

#[test]
fn an_envelope_of_another_version_gives_none() {
    let other = Envelope {
        version: VERSION + 1,
        ..paste(&[b"abc"])
    };
    assert_eq!(decompress(&compress(&other).unwrap(), LIMIT), None);
}

#[test]
fn an_envelope_past_the_limit_is_neither_sent_nor_read_to_its_end() {
    let envelope = paste(&[b"abcabcabc"]);
    let stream = compress(&envelope).unwrap();
    let mut plain = Vec::new();
    ZlibDecoder::new(stream.as_slice()).read_to_end(&mut plain).unwrap();
    assert_eq!(decompress(&stream, plain.len()), Some(envelope));
    assert_eq!(decompress(&stream, plain.len() - 1), None);
    assert_eq!(compress(&paste(&[&vec![b'a'; LIMIT]])), None);
}
