//! The cases of Ghostty's tests: `Screen: promptClickMove …` (`Screen.zig`) and `promptClickRelativeRow`
//! (`Surface.zig`). The marks and the text come from a stream here, as a shell writes them.

use super::*;

const PROMPT: &str = "\x1b]133;P;k=i\x07";
const CONTINUATION: &str = "\x1b]133;P;k=c\x07";
const INPUT: &str = "\x1b]133;B\x07";
const OUTPUT: &str = "\x1b]133;D\x07";

struct Shell {
    terminal: vt::Terminal,
    tracker: PromptTracker,
}

impl Shell {
    /// A shell whose prompt has the click `options`, on `cols` columns and 5 rows, after it wrote `stream`.
    fn new(options: &str, cols: u16, stream: &str) -> Self {
        let mut shell = Self {
            terminal: vt::Terminal::new(cols, 5).unwrap(),
            tracker: PromptTracker::default(),
        };
        shell.write(&format!("\x1b]133;A;{options}\x07"));
        shell.write(stream);
        shell
    }

    /// `> hello`, the cursor after it.
    fn hello(options: &str) -> Self {
        Self::new(options, 20, &format!("{PROMPT}> {INPUT}hello"))
    }

    fn write(&mut self, stream: &str) {
        let mut bytes = stream.as_bytes();
        while let Some(end) = self.tracker.scan(bytes) {
            self.terminal.vt_write(&bytes[..end]);
            self.tracker
                .settle(self.terminal.alternate_screen(), self.terminal.cursor().0);
            bytes = &bytes[end..];
        }
        self.terminal.vt_write(bytes);
    }

    /// Put the cursor on a cell of the window.
    fn cursor(mut self, col: u16, row: u16) -> Self {
        self.write(&format!("\x1b[{};{}H", row + 1, col + 1));
        self
    }

    /// The bytes that a click on the viewport cell sends.
    fn click(&self, col: u16, row: u32) -> Option<String> {
        click(&self.terminal, &self.tracker, (col, row))
            .unwrap()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    /// The arrow keys that a click on the viewport cell sends, left then right.
    fn moves(&self, col: u16, row: u32) -> (usize, usize) {
        let keys = self.click(col, row).unwrap();
        let (left, right) = (keys.matches("\x1b[D").count(), keys.matches("\x1b[C").count());
        assert_eq!(keys.len(), 3 * (left + right), "{keys:?}");
        (left, right)
    }
}

fn line(cols: u16, stream: &str) -> Shell {
    Shell::new("cl=line", cols, stream)
}

fn hello() -> Shell {
    Shell::hello("cl=line")
}

#[test]
fn a_click_right_of_the_cursor_moves_right_to_it() {
    assert_eq!(hello().cursor(2, 0).moves(4, 0), (0, 2));
    // cursor not on input
    let output = line(20, &format!("{PROMPT}> {INPUT}hello{OUTPUT}")).cursor(0, 0);
    assert_eq!(output.moves(4, 0), (0, 0));
    // click on same position
    assert_eq!(hello().cursor(4, 0).moves(4, 0), (0, 0));
    // skips non-input cells
    let mixed = line(20, &format!("{PROMPT}> {INPUT}h{OUTPUT}X{INPUT}llo"));
    assert_eq!(mixed.cursor(2, 0).moves(5, 0), (0, 2));
}

#[test]
fn a_click_left_of_the_cursor_moves_left_to_it() {
    assert_eq!(hello().cursor(6, 0).moves(2, 0), (4, 0));
    // skips non-input cells
    let mixed = line(20, &format!("{PROMPT}> {INPUT}h{OUTPUT}X{INPUT}llo"));
    assert_eq!(mixed.cursor(6, 0).moves(2, 0), (3, 0));
}

#[test]
fn a_click_left_works_with_the_cursor_after_the_last_character() {
    // the cell under the cursor is empty and no input: only the pen tells that the cursor is in the input
    assert_eq!(hello().moves(2, 0), (5, 0));
    assert_eq!(hello().moves(0, 0), (5, 0), "a click on the prompt goes to the start");
    let line_input = line(20, &format!("{PROMPT}> \x1b]133;I\x07hello"));
    assert_eq!(line_input.moves(2, 0), (5, 0));
}

#[test]
fn a_click_follows_a_soft_wrapped_line() {
    let wrapped = || line(10, &format!("{PROMPT}> {INPUT}abcdefghij"));
    assert_eq!(wrapped().cursor(2, 0).moves(1, 1), (0, 9));
    assert_eq!(wrapped().cursor(1, 1).moves(2, 0), (9, 0));
}

#[test]
fn a_click_stops_at_the_end_of_the_line() {
    let two = || line(20, &format!("{PROMPT}> {INPUT}hello\r\nworld"));
    assert_eq!(two().cursor(2, 0).moves(0, 1), (0, 5), "right stops at hard wrap");
    assert_eq!(two().cursor(4, 1).moves(2, 0), (4, 0), "left stops at hard wrap");
    let prompts = format!("{PROMPT}> {INPUT}hello\r\n{CONTINUATION}{INPUT}world\r\n{PROMPT}> {INPUT}again");
    let next_prompt = line(20, &prompts).cursor(0, 1);
    assert_eq!(next_prompt.moves(2, 2), (0, 5), "right stops at non-continuation row");
    // a full row that wraps onto the row of a new prompt
    let mut full = line(10, &format!("{PROMPT}> {INPUT}abcdefghij"));
    full.write(&format!("\r{OUTPUT}\x1b]133;C\x07{INPUT}"));
    assert_eq!(full.cursor(2, 0).moves(1, 1), (0, 7));
}

#[test]
fn a_click_after_the_text_goes_to_its_end() {
    for (cursor, right) in [(2, 5), (7, 0), (6, 1)] {
        assert_eq!(
            hello().cursor(cursor, 0).moves(15, 0),
            (0, right),
            "same line, {cursor}"
        );
        assert_eq!(
            hello().cursor(cursor, 0).moves(5, 1),
            (0, right),
            "lower line, {cursor}"
        );
    }
}

#[test]
fn a_wide_character_takes_one_key() {
    let wide = || line(20, &format!("{PROMPT}> {INPUT}a\u{6F22}b"));
    assert_eq!(wide().moves(2, 0), (3, 0));
    let from_start = || wide().cursor(2, 0);
    assert_eq!(from_start().moves(5, 0), (0, 2));
    for half in [3, 4] {
        assert_eq!(wide().moves(half, 0), (2, 0), "{half}");
        assert_eq!(from_start().moves(half, 0), (0, 1), "{half}");
    }
    // wrapped by a spacer in the last column
    let wrapped = || line(6, &format!("{PROMPT}> {INPUT}abc\u{6F22}d"));
    assert_eq!(wrapped().moves(2, 0), (5, 0));
    assert_eq!(wrapped().cursor(2, 0).moves(5, 0), (0, 3));
}

#[test]
fn the_arrow_keys_follow_the_cursor_key_mode() {
    let mut shell = hello();
    shell.write("\x1b[?1h");
    assert_eq!(shell.click(5, 0).as_deref(), Some("\x1bOD\x1bOD"));
    assert_eq!(shell.cursor(5, 0).click(6, 0).as_deref(), Some("\x1bOC"));
}

#[test]
fn no_click_before_the_prompt_or_away_from_it() {
    assert_eq!(
        Shell::hello("").cursor(2, 0).click(4, 0),
        None,
        "disabled when click is none"
    );
    for options in ["cl=line", "click_events=1", "click_events=2"] {
        let stream = format!("{OUTPUT}out\r\n\r\n{PROMPT}> {INPUT}ls");
        let mut shell = Shell::new(options, 20, &stream);
        assert_eq!(shell.click(1, 1), None, "{options}: before the prompt");
        assert!(shell.click(2, 2).is_some(), "{options}");
        // the program runs
        shell.write("\r\n\x1b]133;C\x07");
        assert_eq!(shell.click(2, 2), None, "{options}: the cursor is at no prompt");
    }
}

#[test]
fn click_events_send_one_mouse_press() {
    let clicked = |options, scroll: isize| {
        // 8 lines of output, then the prompt on rows 2 and 3 of the window
        let output = "out\r\n".repeat(8);
        let stream = format!("{OUTPUT}{output}{PROMPT}top\r\n> {INPUT}ls\r\nmore");
        let mut shell = Shell::new(options, 20, &stream);
        shell.terminal.scroll_viewport(vt::Scroll::Rows(scroll));
        shell
    };
    assert_eq!(
        clicked("click_events=1", 0).click(7, 3).as_deref(),
        Some("\x1b[<0;8;4M")
    );
    assert_eq!(
        clicked("click_events=2", 0).click(7, 3).as_deref(),
        Some("\x1b[<0;8;2M")
    );
    assert_eq!(
        clicked("click_events=2", 0).click(0, 2).as_deref(),
        Some("\x1b[<0;1;1M")
    );
    // a click below the text is for the shell to judge
    assert_eq!(
        clicked("click_events=2", 0).click(0, 4).as_deref(),
        Some("\x1b[<0;1;3M")
    );
    // scrolled back by one row, the same cells are one row lower in the window
    assert_eq!(
        clicked("click_events=1", -1).click(7, 4).as_deref(),
        Some("\x1b[<0;8;5M")
    );
    assert_eq!(
        clicked("click_events=2", -1).click(7, 4).as_deref(),
        Some("\x1b[<0;8;2M")
    );
    assert_eq!(clicked("click_events=2", -1).click(7, 2), None);
}

#[test]
fn a_prompt_counts_from_its_first_row_in_the_scrollback() {
    // the prompt's own rows push its start out of the window
    let rows = "row\r\n".repeat(6);
    let shell = Shell::new("click_events=2", 20, &format!("{PROMPT}{rows}> {INPUT}ls"));
    assert_eq!(shell.click(0, 0).as_deref(), Some("\x1b[<0;1;3M"));
    // the scrollback lost the start: the first row left counts
    let lost = format!("\x1b]133;C\x07out\r\n{CONTINUATION}a\r\nb{INPUT}");
    let shell = Shell::new("click_events=2", 20, &lost);
    assert_eq!(shell.click(0, 2).as_deref(), Some("\x1b[<0;1;2M"));
    assert_eq!(shell.click(0, 0), None);
    // no row above the continuations: the one nearest to the cursor counts
    let top = format!("\x1b]133;C\x07{CONTINUATION}a\r\nb\r\nc{INPUT}");
    let shell = Shell::new("click_events=2", 20, &top);
    assert_eq!(shell.click(0, 2).as_deref(), Some("\x1b[<0;1;1M"));
    assert_eq!(shell.click(0, 1), None);
    // no row of a prompt at all, only its input
    let shell = Shell::new("click_events=2", 20, &format!("\x1b]133;C\x07{INPUT}ls"));
    assert!(shell.terminal.cursor_at_prompt());
    assert_eq!(shell.click(0, 0), None);
}
