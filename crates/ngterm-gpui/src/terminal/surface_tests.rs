//! Surface actions over a real PTY, shared with the input and paint edge-case tests.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, point, px, size};
use ngterm_core::ghostty_config::{DEFAULTS, Loader};
use ngterm_host::TextScope;
use ngterm_term::{GridPoint, Pane, PaneCommand, PaneConfig, SelectionText};

use super::super::tests::run_queued;
use super::super::{Shared, Terminal, TerminalConfig, TerminalEvent, TerminalSpec, TerminalView, ViewRole};
use super::*;

pub(crate) const ECHO: &str = "stty raw -echo; printf 'ready\\r\\n'; exec cat -v";

pub(crate) fn config(extra: &str) -> TerminalConfig {
    let mut loader = Loader::new(None);
    loader.load_text("ghostty-defaults.conf", DEFAULTS);
    loader.load_text(
        "test.conf",
        &format!("font-size = 12\nwindow-padding-x = 2\nwindow-padding-y = 2\n{extra}"),
    );
    TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config)
}

pub(crate) struct Fixture<'a> {
    pub(crate) terminal: Entity<Terminal>,
    pub(crate) view: Entity<TerminalView>,
    pub(crate) events: Rc<RefCell<Vec<TerminalEvent>>>,
    pub(crate) cx: &'a mut VisualTestContext,
    /// The keys come from a Windows keyboard.
    pub(crate) windows_keys: bool,
    _dir: tempfile::TempDir,
    _end: super::super::QuitAtEnd,
}

impl<'a> Fixture<'a> {
    pub(crate) fn new(cx: &'a mut TestAppContext, script: &str, extra: &str) -> Self {
        Self::with_spec(cx, TerminalSpec::default(), script, extra)
    }

    /// [`Self::new`] for a terminal of `spec` (a remote pane's).
    pub(crate) fn with_spec(cx: &'a mut TestAppContext, spec: TerminalSpec, script: &str, extra: &str) -> Self {
        Self::with_pane(cx, spec, script, extra, |config| config)
    }

    /// [`Self::with_spec`] with the pane's own configuration changed by `adapt`.
    pub(crate) fn with_pane(
        cx: &'a mut TestAppContext,
        spec: TerminalSpec,
        script: &str,
        extra: &str,
        adapt: fn(PaneConfig) -> PaneConfig,
    ) -> Self {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let mut command = PaneCommand::new("/bin/sh").arg("-c").arg(script).cwd(dir.path());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("NGTERM_") || key.to_string_lossy().starts_with("AGTERM_") {
                command = command.env_remove(key);
            }
        }
        let spawn: super::super::Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &adapt(config)));
        let end = super::super::QuitAtEnd(cx.clone());
        // settle the test platform's initial scale before the child can draw a full screen
        let terminal = cx.new(|cx| Terminal::gated(spec, config(extra), Box::new(|| {}), cx));
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&events);
        cx.update(|cx| {
            cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
        });
        let window = cx.open_window(size(px(640.), px(480.)), |_, cx| {
            TerminalView::new(&terminal, ViewRole::Owner, cx)
        });
        let view = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        cx.simulate_scale_factor_change(1.0);
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| terminal.shared().launch_with(spawn, false));
        let mut fixture = Self {
            terminal,
            view,
            events,
            cx,
            windows_keys: true,
            _dir: dir,
            _end: end,
        };
        fixture.wait("ready");
        fixture
    }

    pub(crate) fn shared(&self) -> Rc<Shared> {
        self.terminal
            .read_with(self.cx, |terminal, _| Rc::clone(terminal.shared()))
    }

    pub(crate) fn pane(&self) -> Rc<Pane> {
        self.shared().pane().unwrap()
    }

    pub(crate) fn settle(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            crate::terminal::run_frame(self.cx);
            if done(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out: {:?}; all: {:?}; grid: {:?}",
                self.text(),
                self.pane().read_text(ngterm_term::TextRegion::All),
                self.shared().laid.get()
            );
            std::thread::yield_now();
        }
    }

    pub(crate) fn text(&self) -> String {
        self.view.read_with(self.cx, |view, _| {
            view.painted().map(|frame| frame.lines().join("\n")).unwrap_or_default()
        })
    }

    pub(crate) fn wait(&mut self, needle: &str) {
        self.settle(|fixture| fixture.text().contains(needle));
    }

    pub(crate) fn configure(&mut self, extra: &str) {
        self.terminal
            .update(self.cx, |terminal, cx| terminal.set_config(config(extra), cx));
        self.cx.run_until_parked();
    }

    pub(crate) fn perform(&self, action: &str) -> bool {
        self.terminal.read_with(self.cx, |terminal, _| {
            terminal.surface().perform(&action.parse().unwrap())
        })
    }

    pub(crate) fn selection(&self) -> Option<String> {
        self.pane().selection_text(SelectionText::Raw)
    }

    pub(crate) fn at(col: u16, row: u16) -> gpui_kit::Point<gpui_kit::Pixels> {
        point(px(7.0 + f32::from(col) * 10.0), px(12.0 + f32::from(row) * 21.0))
    }

    pub(crate) fn bounds() -> gpui_kit::Bounds<gpui_kit::Pixels> {
        gpui_kit::Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)))
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn injected_text_commits_preedit_before_embedded_and_final_returns(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    f.shared().set_preedit(Some("compose".into()));
    let mut surface = TerminalSurface::new(f.shared());
    assert!(surface.type_text("first\rsecond\n"));
    f.wait("composefirst^Msecond^M");
    assert_eq!(f.shared().preedit(), None);
    assert!(surface.binding_action("not_a_binding"));
    assert!(!surface.perform(&Action::CopyToClipboard(CopyFormat::Plain)));
}

#[test]
fn every_selection_adjustment_keeps_its_direction() {
    use binds::SelectionAdjust as Core;
    for (input, expected) in [
        (Core::Left, SelectionAdjust::Left),
        (Core::Right, SelectionAdjust::Right),
        (Core::Up, SelectionAdjust::Up),
        (Core::Down, SelectionAdjust::Down),
        (Core::PageUp, SelectionAdjust::PageUp),
        (Core::PageDown, SelectionAdjust::PageDown),
        (Core::Home, SelectionAdjust::Home),
        (Core::End, SelectionAdjust::End),
        (Core::BeginningOfLine, SelectionAdjust::BeginningOfLine),
        (Core::EndOfLine, SelectionAdjust::EndOfLine),
    ] {
        assert_eq!(selection_adjust(input), expected);
    }
}

/// As Ghostty: `text:` that does not decode writes nothing and still counts as performed.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_text_action_that_does_not_decode_writes_nothing_and_performs(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "stty raw -echo; printf 'ready'; exec cat -v", "");
    f.wait("ready");
    assert!(f.perform("text:\\q"));
    assert!(f.perform("text:ok"));
    f.wait("readyok");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn scroll_actions_move_by_rows_pages_and_truncated_fractions(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "seq 1 80; printf 'ready'; exec cat", "");
    assert!(f.perform("scroll_to_top"));
    f.settle(|f| f.text().starts_with("1\n2\n"));
    for (action, expected) in [
        ("scroll_page_down", "23\n24\n"),
        ("scroll_page_up", "1\n2\n"),
        ("scroll_page_lines:4", "5\n6\n"),
        ("scroll_page_fractional:0.25", "10\n11\n"),
        ("scroll_page_fractional:-0.25", "5\n6\n"),
    ] {
        assert!(f.perform(action), "{action}");
        f.settle(|f| f.text().starts_with(expected));
    }
    assert!(f.perform("jump_to_prompt:1"));
    assert!(f.perform("scroll_to_bottom"));
    f.wait("ready");
    let surface = TerminalSurface::new(f.shared());
    assert!(surface.read_text(TextScope::All).unwrap().starts_with("1\n2\n"));
    assert!(!surface.read_text(TextScope::Screen).unwrap().starts_with("1\n2\n"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn copy_clears_selection_only_when_configured(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, "printf 'ready'; exec cat", "selection-clear-on-copy = true\n");
    f.pane()
        .select(GridPoint::viewport(0, 0), GridPoint::viewport(4, 0), false)
        .unwrap();
    assert!(f.perform("copy_to_clipboard"));
    run_queued(&f.terminal, f.cx);
    assert_eq!(
        f.cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("ready")
    );
    assert_eq!(f.selection(), None);
    assert!(!f.perform("copy_to_clipboard"));
}

const HTML_COLORS: &str = "palette = 1=#abcdef\nbackground = #123456\nforeground = #fedcba\n";
const HTML_SCREEN: &str = "background-color: #123456;color: #fedcba;\">";
const HTML_RED: &str = "color: rgb(171, 205, 239);\">";

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn an_html_copy_has_the_screen_colors_only_without_plain_text(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, "printf '\\033[31mready'; exec cat", HTML_COLORS);
    f.pane()
        .select(GridPoint::viewport(0, 0), GridPoint::viewport(4, 0), false)
        .unwrap();
    for (action, plain, screen) in [
        ("copy_to_clipboard:html", None, true),
        ("copy_to_clipboard:mixed", Some("ready"), false),
    ] {
        assert!(f.perform(action), "{action}");
        // GPUI's test clipboard keeps no HTML beside a text, so the queued copy is read
        let queued = f.shared().take_effects();
        let [Effect::CopyHtml { text, html, .. }] = queued.as_slice() else {
            panic!("{action}: {queued:?}");
        };
        assert_eq!(text.as_deref(), plain, "{action}");
        assert!(html.contains(&format!("{HTML_RED}ready")), "{action}: {html}");
        assert_eq!(html.contains(HTML_SCREEN), screen, "{action}: {html}");
    }
}

const VT_SCREEN: &str = "\x1b]10;rgb:fe/dc/ba\x1b\\\x1b]11;rgb:12/34/56\x1b\\";
const VT_RED: &str = "\x1b[0m\x1b[38;2;171;205;239m";

/// The text on the clipboard after `action`.
fn copied(f: &mut Fixture<'_>, action: &str) -> String {
    assert!(f.perform(action), "{action}");
    run_queued(&f.terminal, f.cx);
    f.cx.read_from_clipboard().and_then(|item| item.text()).unwrap()
}

/// The text of the file `action` writes, removed again.
fn written(f: &mut Fixture<'_>, action: &str) -> String {
    let path = copied(f, action);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    text
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn vt_copies_and_screen_files_have_their_colors(cx: &mut TestAppContext) {
    let mut f = Fixture::new(
        cx,
        "printf '\\033[31m'; seq 1 80; printf 'ready'; exec cat",
        HTML_COLORS,
    );
    f.pane().select_all().unwrap();
    let start = format!("{VT_SCREEN}{VT_RED}1\x1b[0m\r\n");
    for action in ["write_screen_file", "write_scrollback_file", "write_selection_file"] {
        let vt = written(&mut f, &format!("{action}:copy,vt"));
        assert!(vt.starts_with(&start), "{action}: {vt:?}");
    }
    let vt = copied(&mut f, "copy_to_clipboard:vt");
    assert!(vt.starts_with(&start), "{vt:?}");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_codepoint_map_applies_to_copies_alone_and_follows_a_reload(cx: &mut TestAppContext) {
    let mut f = Fixture::new(
        cx,
        "printf '\u{2500}\u{2502}ready'; exec cat",
        "clipboard-codepoint-map = U+2500-U+2502=<\nclipboard-codepoint-map = U+2502=U+007C\n",
    );
    f.pane()
        .select(GridPoint::viewport(0, 0), GridPoint::viewport(6, 0), false)
        .unwrap();
    assert_eq!(copied(&mut f, "copy_to_clipboard:plain"), "<|ready");
    assert!(copied(&mut f, "copy_to_clipboard:vt").ends_with("<|ready"));
    for (action, plain) in [
        ("copy_to_clipboard:html", None),
        ("copy_to_clipboard:mixed", Some("<|ready")),
    ] {
        assert!(f.perform(action), "{action}");
        let queued = f.shared().take_effects();
        let [Effect::CopyHtml { text, html, .. }] = queued.as_slice() else {
            panic!("{action}: {queued:?}");
        };
        assert_eq!(text.as_deref(), plain, "{action}");
        assert!(html.contains("&lt;|ready"), "{action}: {html}");
    }
    for format in ["plain", "vt", "html"] {
        let text = written(&mut f, &format!("write_selection_file:copy,{format}"));
        assert!(!text.contains("|ready"), "{format}: {text}");
    }
    assert_eq!(f.selection().as_deref(), Some("\u{2500}\u{2502}ready"));
    let surface = TerminalSurface::new(f.shared());
    assert_eq!(surface.read_selection().as_deref(), Some("\u{2500}\u{2502}ready"));

    for (lines, expected) in [
        ("clipboard-codepoint-map = U+2500=U+002D\n", "-\u{2502}ready"),
        (
            "clipboard-codepoint-map = U+2500=x\nclipboard-codepoint-map =\n",
            "\u{2500}\u{2502}ready",
        ),
    ] {
        let reloaded = config(&format!("{lines}copy-on-select = clipboard\n"));
        f.terminal
            .update(f.cx, |terminal, cx| terminal.set_config(reloaded, cx));
        assert_eq!(copied(&mut f, "copy_to_clipboard:plain"), expected, "{lines}");
        f.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()));
        assert_eq!(copied(&mut f, "select_all"), expected, "copy-on-select: {lines}");
    }
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn html_screen_files_have_their_colors(cx: &mut TestAppContext) {
    let mut f = Fixture::new(
        cx,
        "printf '\\033[31m'; seq 1 80; printf 'ready'; exec cat",
        HTML_COLORS,
    );
    f.pane().select_all().unwrap();
    for action in ["write_screen_file", "write_scrollback_file", "write_selection_file"] {
        let html = written(&mut f, &format!("{action}:copy,html"));
        assert!(
            html.contains(&format!("{HTML_SCREEN}<div style=\"display: inline;{HTML_RED}1</div>")),
            "{action}: {html}"
        );
    }
}
