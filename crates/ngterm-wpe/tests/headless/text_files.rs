//! A diff page's file jumps (upstream's `TextPageRenderingTests` cases of #997) in a real isolated `WebKit` world: the
//! document is the one `ngterm_core::html::text_page::html` builds, so the file index the core writes and the rows the
//! renderer draws must agree, and `text.js` shows the file in view, lists the files and jumps to one.

use std::time::{Duration, Instant};

use ngterm_core::html::text_page::{self, Caret, PageState, SearchState};
use ngterm_wpe::{Input, Key, Load, MessageHandler, Modifiers, ViewId};

use crate::cases::Context;
use crate::support::{Harness, Outcome, ensure};
use crate::text::{HANDLER, WORLD, style, view_of};

/// One file of a patch with `lines` lines, `changes` naming the lines changed (upstream's `section`).
fn section(name: &str, lines: usize, changes: &[usize]) -> Vec<String> {
    let mut rows = vec![
        format!("diff --git a/{name} b/{name}"),
        format!("--- a/{name}"),
        format!("+++ b/{name}"),
        format!("@@ -1,{lines} +1,{lines} @@"),
    ];
    for i in 0..lines {
        if changes.contains(&i) {
            rows.extend([format!("-old {i}"), format!("+new {i}")]);
        } else {
            rows.push(format!(" line {i}"));
        }
    }
    rows
}

/// Upstream's `fourFiles`: four sections, the third mode-only, holding four changes; headers at rows 0, 35, 71, 74.
fn four_files() -> String {
    let mut rows = section("a.go", 30, &[2]);
    rows.extend(section("b.go", 30, &[20, 25]));
    rows.extend(["diff --git a/c.sh b/c.sh", "old mode 100644", "new mode 100755"].map(str::to_owned));
    rows.extend(section("d.go", 30, &[3]));
    rows.join("\n") + "\n"
}

/// The document the app builds for `text` as a `.diff` page.
fn diff_document(text: &str) -> Load {
    Load::Html {
        html: text_page::html(text, Some("diff"), None, &style(), &PageState::default()),
        base_uri: None,
    }
}

/// The file button's path and place (upstream's `fileButton`).
const FILE_BUTTON: &str = "(document.querySelector('.ngterm-file-path')?.textContent ?? '').replace(/\\u200e/g, '') + ' ' \
     + (document.querySelector('.ngterm-file-place')?.textContent ?? '')";
/// The change counter's text.
const CHANGES_LABEL: &str = "document.querySelector('.ngterm-changes span').textContent";
/// The open file list's rows, `>` marking the selected one, and whether its filter has the keyboard; `closed` when
/// shut (upstream's `fileMenu`).
const FILE_MENU: &str = "(() => {
  const menu = document.querySelector('.ngterm-files-menu');
  if (menu.hidden) return 'closed';
  const rows = [...menu.querySelectorAll('.ngterm-files-row')];
  return rows.map((row) => (row.getAttribute('aria-selected') === 'true' ? '>' : '') + row.lastChild.textContent).join(',')
    + '|' + (document.activeElement === menu.querySelector('input'));
})()";

/// How far file row `line`'s top sits below the bar, in pixels (upstream's `headerGap`).
fn header_gap(line: usize) -> String {
    format!(
        "(() => {{
          const pre = document.querySelector('#ngterm-page pre');
          const style = getComputedStyle(pre);
          const top = document.getElementById('ngterm-page').offsetTop + pre.offsetTop + parseFloat(style.paddingTop)
            + {line} * parseFloat(style.lineHeight);
          return Math.round(top - document.scrollingElement.scrollTop - document.querySelector('.ngterm-bar').offsetHeight);
        }})()"
    )
}

/// `expression`'s value in the renderer's world, as a string.
fn read(h: &Harness, view: ViewId, expression: &str) -> Result<String, String> {
    let encoded = h
        .evaluate(view, &format!("String({expression})"), Some(WORLD))?
        .ok_or("no answer")?;
    serde_json::from_str(&encoded).map_err(|error| error.to_string())
}

/// Waits until `expression` reads `expected`, as the renderer's scroll handlers run after the frame.
fn wait_for(h: &Harness, view: ViewId, expression: &str, expected: &str) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = read(h, view, expression)?;
        if value == expected {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{expression}: {value:?}, not {expected:?}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs `script` in the renderer's world for its effect.
fn run(h: &Harness, view: ViewId, script: &str) -> Outcome {
    h.evaluate(view, &format!("{script}; true"), Some(WORLD)).map(drop)
}

/// A page key, as the page's own key handler takes it.
fn press(h: &Harness, view: ViewId, key: &str) -> Outcome {
    run(
        h,
        view,
        &format!(
            "window.dispatchEvent(new KeyboardEvent('keydown', {{ key: {}, bubbles: true }}))",
            quoted(key)
        ),
    )
}

/// A key typed into the open file list's filter.
fn file_key(h: &Harness, view: ViewId, key: &str, ctrl: bool) -> Outcome {
    run(
        h,
        view,
        &format!(
            "document.querySelector('.ngterm-files-menu input').dispatchEvent(new KeyboardEvent('keydown', \
             {{ key: {}, ctrlKey: {ctrl}, bubbles: true }}))",
            quoted(key)
        ),
    )
}

/// The file list's filter set to `value`.
fn filter(h: &Harness, view: ViewId, value: &str) -> Outcome {
    run(
        h,
        view,
        &format!(
            "(() => {{ const field = document.querySelector('.ngterm-files-menu input'); field.value = {}; \
             field.dispatchEvent(new Event('input')); }})()",
            quoted(value)
        ),
    )
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The four-file page, shown at `width` and settled on its first file.
fn four_files_view(h: &Harness, width: u32) -> Result<ViewId, String> {
    let view = view_of(h, width, Vec::new(), Vec::new());
    h.load(view, diff_document(&four_files()))?;
    wait_for(h, view, FILE_BUTTON, "a.go 1/4")?;
    wait_for(h, view, CHANGES_LABEL, "4 changes")?;
    Ok(view)
}

fn close(h: &Harness, view: ViewId) {
    h.host.close_view(view);
    h.forget(view);
}

/// Upstream's `testAPickedFileShowsItsHeaderAndMakesItsFirstChangeCurrent`,
/// `testAFileWithNoChangeClearsTheChangeAndAnEmptyFilterPicksNothing` and
/// `testTheOpenFileListKeepsPageKeysAndTheFileFollowsTheScroll`: Wrap leads the bar; `f` opens the list on the file in
/// view; arrows and Ctrl-N move; Enter puts the file's header under the bar and makes its first change current; the
/// filter matches in any case, an empty match picks nothing, and Escape closes; typing in the list never reaches the
/// page's keys; the button follows the scroll.
pub fn file_list(h: &Harness, _: &Context) -> Outcome {
    let view = four_files_view(h, 720)?;
    let first = read(
        h,
        view,
        "document.querySelector('.ngterm-bar').firstElementChild.className",
    )?;
    ensure(first == "ngterm-wrap", || format!("the bar opens with {first:?}"))?;

    press(h, view, "f")?;
    wait_for(h, view, FILE_MENU, ">a.go,b.go,c.sh,d.go|true")?;
    file_key(h, view, "ArrowDown", false)?;
    file_key(h, view, "n", true)?;
    wait_for(h, view, FILE_MENU, "a.go,b.go,>c.sh,d.go|true")?;
    file_key(h, view, "ArrowUp", false)?;
    file_key(h, view, "Enter", false)?;
    wait_for(h, view, FILE_MENU, "closed")?;
    wait_for(h, view, FILE_BUTTON, "b.go 2/4")?;
    wait_for(h, view, &header_gap(35), "0")?;
    wait_for(h, view, CHANGES_LABEL, "change 2 of 4")?;

    press(h, view, "f")?;
    filter(h, view, "SH")?;
    wait_for(h, view, FILE_MENU, ">c.sh|true")?;
    file_key(h, view, "Enter", false)?;
    wait_for(h, view, FILE_BUTTON, "c.sh 3/4")?;
    wait_for(h, view, CHANGES_LABEL, "4 changes")?;
    press(h, view, "f")?;
    filter(h, view, "zz")?;
    wait_for(h, view, FILE_MENU, "|true")?;
    file_key(h, view, "Enter", false)?;
    file_key(h, view, "w", false)?;
    file_key(h, view, "Escape", false)?;
    wait_for(h, view, FILE_MENU, "closed")?;
    wait_for(h, view, FILE_BUTTON, "c.sh 3/4")?;
    wait_for(
        h,
        view,
        "document.querySelector('.ngterm-wrap').textContent",
        "Wrap: off",
    )?;

    run(
        h,
        view,
        "document.scrollingElement.scrollTop = document.scrollingElement.scrollHeight",
    )?;
    wait_for(h, view, FILE_BUTTON, "d.go 4/4")?;
    run(h, view, "document.scrollingElement.scrollTop = 0")?;
    wait_for(h, view, FILE_BUTTON, "a.go 1/4")?;
    close(h, view);
    Ok(())
}

/// The next `{fileList}` report of `view`, the page's other reports answered and passed over.
fn file_list_reported(h: &Harness, view: ViewId) -> Result<bool, String> {
    loop {
        let message = h.script_message(view)?;
        h.host.reply_script_message(message.token, Ok("null".to_owned()));
        let body: serde_json::Value =
            serde_json::from_str(message.body.as_deref().unwrap_or("null")).map_err(|error| error.to_string())?;
        if let Some(open) = body.get("fileList").and_then(serde_json::Value::as_bool) {
            return Ok(open);
        }
    }
}

/// ngterm's `text-file-list.js`: the app keymap sees Ctrl-N and Ctrl-P before the page, so the page tells the app
/// when its file list gets the keyboard and when it loses it, by Escape, a pick or a click elsewhere.
pub fn file_list_report(h: &Harness, _: &Context) -> Outcome {
    let handler = MessageHandler {
        name: HANDLER.to_owned(),
        world: Some(WORLD.to_owned()),
    };
    let view = view_of(h, 720, Vec::new(), vec![handler]);
    h.load(view, diff_document(&four_files()))?;
    wait_for(h, view, FILE_BUTTON, "a.go 1/4")?;
    press(h, view, "f")?;
    ensure(file_list_reported(h, view)?, || "`f` opens the list".to_owned())?;
    file_key(h, view, "Escape", false)?;
    ensure(!file_list_reported(h, view)?, || "Escape closes the list".to_owned())?;
    press(h, view, "f")?;
    ensure(file_list_reported(h, view)?, || "`f` opens the list again".to_owned())?;
    file_key(h, view, "Enter", false)?;
    ensure(!file_list_reported(h, view)?, || "a pick closes the list".to_owned())?;
    press(h, view, "f")?;
    ensure(file_list_reported(h, view)?, || "`f` opens it again".to_owned())?;
    run(h, view, "document.activeElement.blur()")?;
    ensure(!file_list_reported(h, view)?, || "a blur closes the list".to_owned())?;
    close(h, view);
    Ok(())
}

/// Upstream's `testAFileJumpTakesANumberOrAPathAndReportsTheFileInView` and
/// `testStepsGoOnFromAPickedChangeBelowTheView` through the call the app makes (`ngtermTextFileGo`): a path or a number
/// reaches its file and answers it, a missing one answers no file; the jump's change is the step's origin, which the
/// rebuild reads back (`ngtermTextNavigation`), and a step moves the button to the file it reached.
pub fn file_jump(h: &Harness, _: &Context) -> Outcome {
    let view = four_files_view(h, 720)?;
    let go = |target: &str| {
        read(
            h,
            view,
            &format!("JSON.stringify(ngtermTextFileGo({}))", quoted(target)),
        )
    };
    let reached = go("d.go")?;
    ensure(reached == r#"{"count":4,"current":4,"path":"d.go"}"#, || {
        reached.clone()
    })?;
    wait_for(h, view, FILE_BUTTON, "d.go 4/4")?;
    let reached = go("2")?;
    ensure(reached == r#"{"count":4,"current":2,"path":"b.go"}"#, || {
        reached.clone()
    })?;
    wait_for(h, view, CHANGES_LABEL, "change 2 of 4")?;
    let place = read(
        h,
        view,
        "(() => { const place = ngtermTextNavigation(); return place.entered + '|' + place.file; })()",
    )?;
    ensure(place == "true|2", || format!("entered|file after the jump: {place:?}"))?;
    for missing in ["zz.go", "5", "0"] {
        let answer = go(missing)?;
        ensure(answer == r#"{"count":0,"current":0}"#, || {
            format!("{missing}: {answer}")
        })?;
    }

    press(h, view, "]")?;
    wait_for(h, view, CHANGES_LABEL, "change 3 of 4")?;
    press(h, view, "]")?;
    wait_for(h, view, CHANGES_LABEL, "change 4 of 4")?;
    wait_for(h, view, FILE_BUTTON, "d.go 4/4")?;
    close(h, view);
    Ok(())
}

/// Upstream's `testALoneCarriageReturnKeepsAFileJumpOnItsHeader`: the core counts a lone CR as a line, as the parsed
/// page does, so a jump past one still lands on its file's header.
pub fn file_jump_past_a_carriage_return(h: &Harness, _: &Context) -> Outcome {
    let text = format!(
        "--- a/x\n+++ b/x\n@@ -1,2 +1 @@\n-a\rb\n+c\n{}\n",
        section("y", 30, &[3]).join("\n")
    );
    let view = view_of(h, 720, Vec::new(), Vec::new());
    h.load(view, diff_document(&text))?;
    wait_for(h, view, FILE_BUTTON, "b/x 1/2")?;
    let reached = read(h, view, "JSON.stringify(ngtermTextFileGo('y'))")?;
    ensure(reached == r#"{"count":2,"current":2,"path":"y"}"#, || reached.clone())?;
    wait_for(h, view, &header_gap(6), "0")?;
    close(h, view);
    Ok(())
}

/// Upstream's `testTheFileButtonLeavesTheSearchControlsOnANarrowPage`, at upstream's 440px and at a 320px pane: the
/// file button keeps its place and chevron inside it and ends before the search box, whose controls end inside the
/// page, before and after a step; on a wide page the path shows whole and the counter its text.
pub fn narrow_file_bar(h: &Harness, _: &Context) -> Outcome {
    const FITS: &str = "(() => {
      const width = document.documentElement.clientWidth;
      const box = (selector) => document.querySelector(selector).getBoundingClientRect();
      const button = box('.ngterm-files'), place = box('.ngterm-file-place'), chevron = box('.ngterm-files svg');
      const controls = [...document.querySelectorAll('.ngterm-search input, .ngterm-search button')]
        .map(e => e.getBoundingClientRect().right);
      return [place.width > 0, place.right <= button.right, chevron.right <= button.right,
              button.right <= box('.ngterm-search').left, Math.max(...controls) <= width].join('|');
    })()";
    let long = "ngtermCore/Sources/ngtermCore/ControlProjection+Text.swift";
    let mut rows = section(long, 30, &[2]);
    rows.extend(section("site/commands.html", 30, &[4]));
    let text = rows.join("\n") + "\n";
    for width in [320, 440] {
        let view = view_of(h, width, Vec::new(), Vec::new());
        h.load(view, diff_document(&text))?;
        wait_for(h, view, FILE_BUTTON, &format!("{long} 1/2"))?;
        let opened = read(h, view, FITS)?;
        press(h, view, "]")?;
        wait_for(h, view, CHANGES_LABEL, "change 1 of 2")?;
        let stepped = read(h, view, FITS)?;
        ensure(
            [opened.as_str(), stepped.as_str()] == ["true|true|true|true|true"; 2],
            || format!("{width}px: opened {opened:?}, stepped {stepped:?}"),
        )?;
        close(h, view);
    }
    let view = view_of(h, 1200, Vec::new(), Vec::new());
    h.load(view, diff_document(&text))?;
    wait_for(h, view, FILE_BUTTON, &format!("{long} 1/2"))?;
    let wide = read(
        h,
        view,
        "(() => {
          const path = document.querySelector('.ngterm-file-path'), label = document.querySelector('.ngterm-changes span');
          return [path.clientWidth > 0 && path.clientWidth >= path.scrollWidth, label.offsetWidth > 0].join('|');
        })()",
    )?;
    ensure(wide == "true|true", || format!("1200px: {wide:?}"))?;
    close(h, view);
    Ok(())
}

/// Types `text` as real input on the page.
fn type_keys(h: &Harness, view: ViewId, text: &str) {
    for keyval in text.chars().map(u32::from) {
        for pressed in [true, false] {
            let key = Key {
                keyval,
                keycode: None,
                modifiers: Modifiers::empty(),
                pressed,
            };
            h.host.input(view, Input::Key(key));
        }
    }
}

/// ngterm's `text-caret.js`: a page rebuilt while its search field had the keyboard puts the first key after its load in
/// that field, at the selection. The app makes no call, so no key can come before one. `e` is a page shortcut outside
/// the field.
pub fn first_key_after_a_rebuild(h: &Harness, _: &Context) -> Outcome {
    let search = SearchState {
        query: "xab".to_owned(),
        revision: 3,
        current: 0,
    };
    let state = PageState {
        search: Some(&search),
        caret: Some(Caret { start: 1, end: 2 }),
        ..PageState::default()
    };
    let view = view_of(h, 720, Vec::new(), Vec::new());
    h.host.set_focused(view, true);
    let html = text_page::html("{\"a\":1}\n", Some("jsonl"), None, &style(), &state);
    h.load(view, Load::Html { html, base_uri: None })?;
    type_keys(h, view, "e");
    wait_for(
        h,
        view,
        "(() => { const field = document.querySelector('.ngterm-search input'); \
         return field.value + '|' + field.selectionStart + '|' + (document.activeElement === field); })()",
        "xeb|2|true",
    )?;
    close(h, view);
    Ok(())
}

/// The page's next pointer move keeps it busy, so `WebKit` holds back the press that follows but not the app's calls. Then
/// it sends the active element the `focusin` that Blink sends when the page gets the focus again.
const SLOW_MOVE: &str = "window.addEventListener('mousemove', () => {
  const end = performance.now() + 300;
  while (performance.now() < end);
  document.activeElement.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
}, { once: true })";

/// The point at `share` of the width of the element that `selector` names, at half its height.
fn point(h: &Harness, view: ViewId, selector: &str, share: f64) -> Result<(f64, f64), String> {
    let place = read(
        h,
        view,
        &format!(
            "(() => {{ const box = document.querySelector({}).getBoundingClientRect(); \
             return JSON.stringify([box.x + box.width * {share}, box.y + box.height / 2]); }})()",
            quoted(selector)
        ),
    )?;
    serde_json::from_str(&place).map_err(|error| error.to_string())
}

/// A click at the point that the page gets only after it handled a slow pointer move. The engine keeps keys behind
/// the click, but not the app's calls.
fn slow_click(h: &Harness, view: ViewId, (x, y): (f64, f64)) -> Outcome {
    run(h, view, &format!("order.length = 0; {SLOW_MOVE}"))?;
    h.click(view, x, y);
    Ok(())
}

/// A click at `spot`, then `key` or the app's call, which opens `field` before the page gets the press, then `text`.
fn late_round(h: &Harness, view: ViewId, spot: (f64, f64), key: Option<&str>, field: &str, text: &str) -> Outcome {
    slow_click(h, view, spot)?;
    match key {
        Some(key) => type_keys(h, view, key),
        None => run(h, view, "order.push('call'); ngtermTextFocusSearch()")?,
    }
    // a key that the click before it gave to the field is typed already
    let text_left = key.map_or(text, |key| text.strip_prefix(key).unwrap_or(text));
    let (early, rest) = text_left.split_at(1);
    type_keys(h, view, early);
    wait_for(h, view, "order.includes('mouseup')", "true")?;
    type_keys(h, view, rest);
    // the field can show the same text from the round before, until the first key replaces it
    let typed = key.map_or(0, str::len) + text_left.len();
    wait_for(
        h,
        view,
        "order.filter((kind) => kind === 'keydown').length",
        &typed.to_string(),
    )?;
    wait_for(
        h,
        view,
        &format!("{field}.value + '|' + (document.activeElement === {field})"),
        &format!("{text}|true"),
    )
    .and_then(|()| {
        let first = read(h, view, "order[0]")?;
        let expected = if key.is_some() { "mousedown" } else { "call" };
        ensure(first == expected, || format!("{first} came first, not {expected}"))
    })
    .map_err(|error| format!("a click at {spot:?}, then {key:?}: {error}"))
}

/// A press that the page gets after the key that came later, as on macOS: `text-late-press.js` keeps the field that the
/// key opened. The events come from a script, as the engine puts the click first.
fn overtaken_press(h: &Harness) -> Outcome {
    let find_open = "document.activeElement?.closest('.ngterm-search') !== null";
    let list_open = "!document.querySelector('.ngterm-files-menu').hidden";
    for (key, control, open) in [
        ("/", ".ngterm-search button:last-child", find_open),
        ("f", ".ngterm-files", list_open),
    ] {
        let view = four_files_view(h, 720)?;
        let got = read(
            h,
            view,
            &format!(
                "(() => {{
                  const control = document.querySelector('{control}');
                  const of = (kind) => new MouseEvent(kind, {{ bubbles: true, cancelable: true, detail: 1 }});
                  const click = (press, release) => {{ control.dispatchEvent(press); control.dispatchEvent(release); }};
                  const early = [of('mousedown'), of('click')];
                  document.body.dispatchEvent(new KeyboardEvent('keydown', {{ key: '{key}', bubbles: true }}));
                  const opened = {open};
                  click(...early);
                  const kept = early[0].defaultPrevented && {open};
                  const end = performance.now() + 5;
                  while (performance.now() < end);
                  const prompt = [of('mousedown'), of('click')];
                  click(...prompt);
                  return [opened, kept, {open}].join();
                }})()"
            ),
        )?;
        ensure(got == "true,true,false", || {
            format!("{key}: opened, kept, open after a prompt click: {got}")
        })?;
        close(h, view);
    }
    Ok(())
}

/// ngterm's `text-late-press.js`: a click, then the key or the app's call that opens the find box or the file list,
/// then typed text. The busy page gets the press before the key, but after the app's call. The field takes all of the
/// text in order both times, also when the click was on the field or on a control of the two fields. Other controls
/// still act on the click, and the × button on a scripted one. The same click from after the field opened acts as
/// usual, also when a key follows it at once.
pub fn late_press(h: &Harness, _: &Context) -> Outcome {
    const FIND: &str = "document.querySelector('.ngterm-search input')";
    const FILES: &str = "document.querySelector('.ngterm-files-menu input')";
    const TEXT: (f64, f64) = (300.0, 200.0);
    overtaken_press(h)?;
    let view = four_files_view(h, 720)?;
    h.host.set_focused(view, true);
    // the page's scrollbar takes a press at the right edge, where the bar has its × button
    run(h, view, "document.querySelector('.ngterm-bar').style.right = '40px'")?;
    run(
        h,
        view,
        "window.order = []; for (const kind of ['keydown', 'mousedown', 'mouseup']) \
         window.addEventListener(kind, () => order.push(kind), true)",
    )?;
    press(h, view, "f")?;
    let row = point(h, view, ".ngterm-files-row:nth-child(2)", 0.5)?;
    file_key(h, view, "Escape", false)?;
    let file_button = point(h, view, ".ngterm-files", 0.5)?;
    run(h, view, "ngtermTextSearchSet('new', 1)")?;
    let close_search = point(h, view, ".ngterm-search button:last-child", 0.5)?;
    let field_start = point(h, view, ".ngterm-search input", 0.05)?;
    let wrap = point(h, view, ".ngterm-wrap", 0.5)?;

    let left_field = "document.activeElement.localName !== 'input'";
    let list_closed = "document.querySelector('.ngterm-files-menu').hidden";
    let file_picked = format!("{list_closed} && ({FILE_BUTTON}) === 'b.go 2/4'");
    let search_cleared = format!("{FIND}.value === ''");
    // the click puts the caret near the start of `old`, and the key after it moves it one further
    let caret_moved = format!("document.activeElement === {FIND} && {FIND}.selectionStart < 3");
    for (spot, key, field, text, acted) in [
        (TEXT, Some("/"), FIND, "new", left_field),
        (TEXT, Some("f"), FILES, ".g", left_field),
        (row, Some("f"), FILES, ".g", &file_picked),
        // the click opens the list, so the key is the first of the filter
        (file_button, Some("f"), FILES, "f.g", list_closed),
        (close_search, Some("/"), FIND, "old", &search_cleared),
        (TEXT, None, FIND, "new", left_field),
        (field_start, None, FIND, "old", &caret_moved),
    ] {
        late_round(h, view, spot, key, field, text)?;
        slow_click(h, view, spot)?;
        type_keys(h, view, "o");
        wait_for(h, view, "order.includes('mouseup')", "true")?;
        wait_for(h, view, acted, "true").map_err(|error| format!("a prompt click at {spot:?}: {error}"))?;
        let first = read(h, view, "order[0]")?;
        ensure(first == "mousedown", || format!("{first} came before the press"))?;
    }
    // the find box is still open
    late_round(h, view, TEXT, None, FIND, "new")?;
    run(
        h,
        view,
        "document.querySelector('.ngterm-search button:last-child').click()",
    )?;
    wait_for(h, view, &format!("{FIND}.value"), "")?;
    let wrapped = "document.body.classList.contains('ngterm-wrapped')";
    let before = read(h, view, wrapped)?;
    late_round(h, view, wrap, Some("/"), FIND, "new")?;
    wait_for(h, view, &format!("{wrapped} !== {before}"), "true")?;
    close(h, view);
    Ok(())
}
