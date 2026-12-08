//! Upstream's `JSONLinesTests`.

use super::*;

const MIB: usize = 1 << 20;

fn formatted(text: &str, starts: &[usize]) -> Formatted {
    Formatted {
        text: text.to_owned(),
        starts: starts.to_vec(),
    }
}

#[test]
fn a_record_is_laid_out_from_its_own_tokens() {
    let laid = format(r#"{"b":1,"2":12345678901234567890,"b":1.50e3,"s":"a\"b,{c}:"}"#, MIB);

    assert_eq!(
        laid,
        formatted(
            "{\n  \"b\": 1,\n  \"2\": 12345678901234567890,\n  \"b\": 1.50e3,\n  \"s\": \"a\\\"b,{c}:\"\n}",
            &[0, 6]
        )
    );
}

#[test]
fn nested_containers_indent_and_empty_ones_stay_closed() {
    let laid = format(r#"[ {"a": [1, 2], "e": { }, "l": [ ]}, null ]"#, MIB);

    assert_eq!(
        laid.text,
        "[\n  {\n    \"a\": [\n      1,\n      2\n    ],\n    \"e\": {},\n    \"l\": []\n  },\n  null\n]"
    );
    assert_eq!(laid.starts, [0, 11]);
}

#[test]
fn each_source_line_keeps_its_own_slot() {
    let laid = format("{\"a\":1}\n\nnot json\n42\n{\"b\":[]}\n", MIB);

    assert_eq!(
        laid,
        formatted(
            "{\n  \"a\": 1\n}\n\nnot json\n42\n{\n  \"b\": []\n}\n",
            &[0, 3, 4, 5, 6, 9]
        )
    );
}

#[test]
fn carriage_returns_end_lines() {
    for text in ["{\"a\":1}\r\n{\"b\":2}", "{\"a\":1}\r{\"b\":2}"] {
        assert_eq!(
            format(text, MIB),
            formatted("{\n  \"a\": 1\n}\n{\n  \"b\": 2\n}", &[0, 3, 6]),
            "{text:?}"
        );
    }
}

#[test]
fn an_invalid_record_stays_as_written() {
    for line in [
        "{\"a\":1",
        "{\"a\":1}x",
        "[1,]",
        "{\"a\":1 , }",
        "{a:1}",
        "[01]",
        "[1.]",
        "[1e]",
        "[-]",
        "[tru]",
        "[\"a\\x\"]",
        "[\"a\\u12\"]",
        "[\"a\tb\"]",
        "{\"a\" 1}",
        "{\"a\":1,}",
        "{1:2}",
        "[1 2]",
        "[}",
        "{]",
    ] {
        assert_eq!(format(line, MIB), formatted(line, &[0, 1]), "{line:?}");
    }
}

#[test]
fn every_value_kind_and_escape_is_accepted() {
    let line = r#"{"t":true,"f":false,"n":null,"x":-0.5E+2,"z":0,"s":"\"\\\/\b\f\n\r\té"}"#;

    assert_eq!(format(line, MIB).starts, [0, 8]);
}

#[test]
fn an_empty_file_is_one_slot() {
    assert_eq!(format("", 10), formatted("", &[0, 1]));
}

#[test]
fn the_budget_reserves_room_for_the_raw_lines_after() {
    let first = r#"{"a":1,"b":2}"#;
    let second = r#"{"c":3}"#;
    let text = format!("{first}\n{second}");
    let laid_first = "{\n  \"a\": 1,\n  \"b\": 2\n}";
    let fits = laid_first.len() + 1 + second.len();

    assert_eq!(format(&text, fits).text, format!("{laid_first}\n{second}"));
    let short = format(&text, fits - 1);
    assert_eq!(short.text, format!("{first}\n{{\n  \"c\": 3\n}}"));
    assert_eq!(short.starts, [0, 1, 4]);
}

#[test]
fn no_output_passes_the_budget() {
    let deep = "[".repeat(200) + &"]".repeat(200);
    let text = vec![deep.as_str(); 20].join("\n");
    let laid = format(&deep, usize::MAX);
    let budget = text.len() + 2 * (laid.text.len() - deep.len()) + 10;

    let shown = format(&text, budget);

    assert!(shown.text.len() <= budget);
    assert_eq!(laid.starts, [0, 399]);
    assert_eq!(shown.starts[..4], [0, 399, 798, 799]);
    assert_eq!(shown.starts.last(), Some(&816));
}

#[test]
fn a_budget_smaller_than_the_raw_text_leaves_every_line_raw() {
    assert_eq!(format("{\"a\":1}\n[2]", 3), formatted("{\"a\":1}\n[2]", &[0, 1, 2]));
}
