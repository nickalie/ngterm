//! Each stream goes through a real terminal as well, so the tracker follows the screen that the terminal shows.

use super::*;
use crate::Terminal;

struct Tracked {
    terminal: Terminal,
    tracker: PromptTracker,
}

impl Tracked {
    fn new(stream: &[u8]) -> Self {
        let mut tracked = Self {
            terminal: Terminal::new(20, 5).unwrap(),
            tracker: PromptTracker::default(),
        };
        tracked.write(stream);
        tracked
    }

    fn write(&mut self, mut bytes: &[u8]) {
        while let Some(end) = self.tracker.scan(bytes) {
            self.terminal.vt_write(&bytes[..end]);
            self.tracker.settle(self.terminal.alternate_screen());
            bytes = &bytes[end..];
        }
        self.terminal.vt_write(bytes);
        assert_eq!(self.tracker.alternate, self.terminal.alternate_screen());
    }

    fn input_after(mut self, bytes: &[u8]) -> bool {
        self.write(bytes);
        self.tracker.input()
    }
}

fn click(stream: &[u8]) -> PromptClick {
    Tracked::new(stream).tracker.click()
}

fn input(stream: &[u8]) -> bool {
    Tracked::new(stream).tracker.input()
}

/// `Terminal.zig`'s tests `Terminal: OSC133A …` of the click options.
#[test]
fn a_new_prompt_says_how_it_takes_a_click() {
    for (options, expected) in [
        ("click_events=1", PromptClick::Absolute),
        ("click_events=2", PromptClick::Relative),
        ("click_events=0", PromptClick::None),
        ("cl=m", PromptClick::Arrows),
        ("cl=line", PromptClick::Arrows),
        ("click_events=1;cl=m", PromptClick::Absolute),
        ("click_events=0;cl=v", PromptClick::Arrows),
        ("", PromptClick::None),
        // `Option.read`: unknown values, other keys, and the first of two equal keys
        ("cl=w;aid=14", PromptClick::Arrows),
        ("cl=l", PromptClick::None),
        ("cl", PromptClick::None),
        ("click_events=12", PromptClick::None),
        ("click_events=3;click_events=1", PromptClick::None),
        ("xclick_events=1", PromptClick::None),
        ("aid=14;;click_events=2", PromptClick::Relative),
    ] {
        for action in ['A', 'N'] {
            let stream = format!("\x1b]133;{action};{options}\x07");
            assert_eq!(click(stream.as_bytes()), expected, "{action};{options}");
        }
    }
}

#[test]
fn the_click_state_stays_until_a_new_prompt_or_a_reset_changes_it() {
    let line = b"\x1b]133;A;cl=line\x1b\\$ ".as_slice();
    let after = |rest: &[u8]| click(&[line, rest].concat());
    assert_eq!(after(b""), PromptClick::Arrows);
    assert_eq!(after(b"\x1b]133;A\x07"), PromptClick::Arrows);
    assert_eq!(after(b"\x1b]133;A;click_events=0;cl=x\x07"), PromptClick::Arrows);
    assert_eq!(after(b"\x1b]133;P;click_events=1\x07"), PromptClick::Arrows);
    assert_eq!(after(b"\x1b]133;C\x07out\r\n\x1b]133;D;0\x07"), PromptClick::Arrows);
    assert_eq!(after(b"\x1b]133;N;click_events=2\x07"), PromptClick::Relative);
    assert_eq!(after(b"\x1bc"), PromptClick::None);
    // malformed and unknown marks, a cancelled one, and one that Ghostty has no room for
    for mark in [
        "133;AB;click_events=1",
        "133;Z;click_events=1",
        "133;",
        "133",
        "1337;A;click_events=1",
    ] {
        assert_eq!(
            after(format!("\x1b]{mark}\x07").as_bytes()),
            PromptClick::Arrows,
            "{mark}"
        );
    }
    assert_eq!(after(b"\x1b]133;A;click_events=1\x18\x07"), PromptClick::Arrows);
    // the terminal itself takes and drops the mark at the same length
    for (padding, taken) in [(2031, true), (2032, false), (5000, false)] {
        let mark = format!("\x1b]133;A;click_events=1;{}\x07", "x".repeat(padding));
        let tracked = Tracked::new(mark.as_bytes());
        assert_eq!(tracked.terminal.cursor_at_prompt(), taken, "{padding}");
        assert_eq!(tracked.tracker.click() == PromptClick::Absolute, taken, "{padding}");
    }
}

#[test]
fn the_marks_say_what_the_cursor_writes() {
    let typed = b"\x1b]133;A\x07$ \x1b]133;B\x07ls";
    assert!(!input(b""));
    assert!(!input(b"\x1b]133;A\x07$ "));
    assert!(input(typed));
    for mark in ["A", "N", "P;k=s", "C", "D;0"] {
        let end = format!("\x1b]133;{mark}\x07");
        assert!(!Tracked::new(typed).input_after(end.as_bytes()), "{mark}");
    }
    assert!(!Tracked::new(typed).input_after(b"\x1bc"));
    // a line feed ends the input of `I` only, in each of its forms
    for feed in [
        "\n",
        "\x0b",
        "\x0c",
        "\x1bD",
        "\x1bE",
        "\x1b\u{0a}",
        "\x1b[1\n;1H",
        "\x1b]133;L\x07",
    ] {
        assert!(input(b"$ \x1b]133;I\x07ls\r"));
        let line = Tracked::new(b"$ \x1b]133;I\x07ls");
        assert!(!line.input_after(feed.as_bytes()), "{feed:?}");
        assert!(Tracked::new(typed).input_after(feed.as_bytes()), "{feed:?}");
    }
    assert!(!Tracked::new(b"$ \x1b]133;I\x07ls").input_after(b"\x1b\x84"));
    // a soft wrap does not, and neither does a line feed inside a string
    assert!(Tracked::new(b"\x1b]133;I\x07").input_after(&[b'x'; 30]));
    assert!(Tracked::new(b"\x1b]133;I\x07").input_after(b"\x1b_a\nb\x1b\\\x1b]2;a\nb\x07"));
}

#[test]
fn each_screen_keeps_its_own_state() {
    let typed = b"\x1b]133;A;cl=line\x07$ \x1b]133;B\x07vi";
    for (enter, leave, input_returns) in [
        // the primary screen's own cursor comes back
        ("\x1b[?1049h", "\x1b[?1049l", true),
        ("\x1b[?25;1049h", "\x1b[?1049;25l", true),
        // the cursor goes along in both directions
        ("\x1b[?47h", "\x1b[?47l", false),
        ("\x1b[?1047h", "\x1b[?1047l", false),
    ] {
        let mut tracked = Tracked::new(typed);
        tracked.write(enter.as_bytes());
        assert_eq!(tracked.tracker.click(), PromptClick::None, "{enter:?}");
        assert!(tracked.tracker.input(), "{enter:?}");
        tracked.write(b"\x1b]133;A;click_events=1\x07");
        assert_eq!(tracked.tracker.click(), PromptClick::Absolute, "{enter:?}");
        tracked.write(leave.as_bytes());
        assert_eq!(tracked.tracker.click(), PromptClick::Arrows, "{leave:?}");
        assert_eq!(tracked.tracker.input(), input_returns, "{leave:?}");
    }
    // a reset leaves the alternate screen, and other modes do not change it
    let mut tracked = Tracked::new(b"\x1b[?1049h\x1b]133;A;cl=line\x07\x1bc");
    assert_eq!(tracked.tracker.click(), PromptClick::None);
    tracked.write(b"\x1b[?2004h\x1b[4h\x1b[1049h\x1b]133;A;cl=line\x07");
    assert_eq!(tracked.tracker.click(), PromptClick::Arrows);
    // more parameters than the tracker keeps
    let long = format!("\x1b[?{}1049h", "7;".repeat(10) + &"0".repeat(60));
    tracked.write(long.as_bytes());
}

#[test]
fn the_state_carries_across_writes_split_anywhere() {
    let stream = b"\x1b[?1049h\x1b[?1049l\x1b]133;A;click_events=2\x1b\\$ \x1b]133;B\x07ls\x1b[?47h\x1b[?47l";
    for split in 0..=stream.len() {
        let mut tracked = Tracked::new(&stream[..split]);
        tracked.write(&stream[split..]);
        assert_eq!(tracked.tracker.click(), PromptClick::Relative, "{split}");
        assert!(tracked.tracker.input(), "{split}");
    }
}

#[test]
fn a_mark_counts_after_a_sequence_of_any_length() {
    let start = b"\x1b]133;A;cl=line\x07".as_slice();
    let mark = b"133;A;click_events=2\x07".as_slice();
    for (open, close) in [
        ("\x1b_G", b"\x1b\\\x1b]".as_slice()),
        ("\x1b_G", b"\x18\x1b]"),
        ("\x1b_G", b"\x9c\x1b]"),
        ("\x1b_G", b"\x9d"),
        ("\x1bPq", b"\x1b\\\x1b]"),
        ("\x1bPq", b"\x1a\x1b]"),
        ("\x1b]2;", b"\x07\x1b]"),
        ("\x1b]13;", b"\x18\x1b]"),
        ("\x1b[", b"m\x1b]"),
        ("\x1b[", b"\x18\x1b]"),
        ("\x1b[", b"\x9d"),
    ] {
        for length in [1, 63, 64, 65, 200] {
            let stream = [start, open.as_bytes(), "1".repeat(length).as_bytes(), close, mark].concat();
            assert_eq!(click(&stream), PromptClick::Relative, "{open:?} {length} {close:?}");
        }
    }
}

#[test]
fn a_mark_inside_a_string_or_after_colors_is_read_as_the_terminal_reads_it() {
    let line = b"$ \x1b]133;I\x07\x1b[1;32mls\x1b[0m".as_slice();
    assert!(input(line));
    assert!(!Tracked::new(line).input_after(b"\x1b[1;32m\n\x1b[0m"));
    assert!(!Tracked::new(line).input_after(b"\x1b[0m \x1b[1;3\n2m"));
    // the line feed counts only after the end of the string
    for string in [
        "\x1b]2;title\x07",
        "\x1b_Gdata\x18",
        "\x1bPqdata\x1a",
        "\x1b_Gdata\u{9c}",
    ] {
        let string: Vec<u8> = string.chars().map(|char| char as u8).collect();
        assert!(Tracked::new(line).input_after(&string), "{string:?}");
        assert!(
            !Tracked::new(line).input_after(&[string.as_slice(), b"\n"].concat()),
            "{string:?}"
        );
    }
    let payload = [b"\x1b_G".as_slice(), &[b'x'; 100], b"]133;A;click_events=1\x07\x1b\\"].concat();
    assert_eq!(click(&payload), PromptClick::None);
    // the `?` of a sequence that changes the screen comes first
    assert_eq!(
        click(b"\x1b]133;A;cl=line\x07\x1b[1?1049h\x1b[>1049h"),
        PromptClick::Arrows
    );
}
