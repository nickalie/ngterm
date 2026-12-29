//! Each stream goes through a real terminal as well, which tells the tracker its screen and its cursor.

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
            self.tracker
                .settle(self.terminal.alternate_screen(), self.terminal.cursor().0);
            bytes = &bytes[end..];
        }
        self.terminal.vt_write(bytes);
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
    assert_eq!(after(b"\x1b]133;A;click_events=1;\x18\x07"), PromptClick::Arrows);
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
    // a line feed ends the input of `I` only
    for feed in ["\n", "\x0b", "\x0c", "\x1b[1\n;1H", "\x1b[0m\n", "\x1b]133;L\x07"] {
        let line = Tracked::new(b"$ \x1b]133;I\x07ls");
        assert!(!line.input_after(feed.as_bytes()), "{feed:?}");
        assert!(Tracked::new(typed).input_after(feed.as_bytes()), "{feed:?}");
    }
    // a soft wrap does not, and neither does a fresh line at the start of a line
    assert!(input(&[b"\x1b]133;I\x07".as_slice(), &[b'x'; 30]].concat()));
    assert!(input(b"\x1b]133;I\x07ls\r\x1b]133;L\x07"));
}

#[test]
fn a_mark_on_the_alternate_screen_leaves_the_prompt() {
    let typed = b"\x1b]133;A;cl=line\x07$ \x1b]133;B\x07vi";
    for mode in ["1049", "1047", "47", "25;1049"] {
        let program = format!("\x1b[?{mode}h\x1b]133;A;click_events=1\x07");
        let mut tracked = Tracked::new(&[typed, program.as_bytes()].concat());
        assert!(tracked.terminal.alternate_screen(), "{mode}");
        tracked.write(format!("\x1b[?{mode}l").as_bytes());
        assert_eq!(tracked.tracker.click(), PromptClick::Arrows, "{mode}");
        assert!(tracked.tracker.input(), "{mode}");
        tracked.write(b"\x1b]133;A;click_events=1\x07");
        assert_eq!(tracked.tracker.click(), PromptClick::Absolute, "{mode}");
    }
}

#[test]
fn the_state_carries_across_writes_split_anywhere() {
    let stream = b"\x1b]133;A;cl=line\x07\x1bc\x1b[m\x1b]133;A;click_events=2\x1b\\$ \x1b]133;B\x07ls";
    let reset = b"\x1b]133;A;cl=line\x07\x1bc$ \x1b]133;B\x07ls";
    for (stream, expected) in [(&stream[..], PromptClick::Relative), (&reset[..], PromptClick::None)] {
        for split in 0..=stream.len() {
            let mut tracked = Tracked::new(&stream[..split]);
            tracked.write(&stream[split..]);
            assert_eq!(tracked.tracker.click(), expected, "{split}");
            assert!(tracked.tracker.input(), "{split}");
        }
        let mut tracked = Tracked::new(b"");
        stream.chunks(1).for_each(|byte| tracked.write(byte));
        assert_eq!(tracked.tracker.click(), expected);
    }
}

/// The terminal is the judge: with no other mark in the stream, its cursor is at a prompt only if it took this one.
#[test]
fn a_mark_counts_where_the_terminal_takes_one() {
    let mark = "]133;A;click_events=2\x07";
    for (before, taken) in [
        ("\x1b_Gdata\x1b\\\x1b", true),
        ("\x1b_Gdata\x1b", true),
        ("\x1b_Gdata", false),
        ("\x1bPqdata\x1a\x1b", true),
        ("\x1bPqdata", false),
        ("\x1b]2;title\x1b", true),
        ("\x1b]2;title", false),
        ("\x1b]13\x1b", true),
        ("\x1b[1;3\x1b", true),
        ("\x1b[1;3", false),
        ("\x1b\x1b", true),
        ("", false),
    ] {
        let tracked = Tracked::new(format!("{before}{mark}").as_bytes());
        assert_eq!(tracked.terminal.cursor_at_prompt(), taken, "{before:?}");
        assert_eq!(tracked.tracker.click() == PromptClick::Relative, taken, "{before:?}");
    }
}
