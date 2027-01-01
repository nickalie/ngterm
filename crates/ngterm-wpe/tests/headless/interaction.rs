//! The cases for what an offscreen page cannot draw or connect itself (`engine::interaction`, `engine::ime`): the
//! clipboard in and out, `<select>` popups, the context menu's hit test, and an input method's composition.

use ngterm_wpe::{
    Button, EditingCommand, Event, InjectionTime, Input, Key, LoadEvent, MessageHandler, Modifiers, OptionKind,
    Pointer, PointerKind, SchemeResponse, Settings, UserScript, ViewId,
};

use crate::cases::Context;
use crate::support::{Harness, Outcome, SCHEME, ensure, page};

/// A page's copy reaches the consumer; the consumer's text reaches the page's paste, by editing command and by key.
pub fn clipboard(h: &Harness, _: &Context) -> Outcome {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(view, page("<textarea id=t>copied from the page</textarea>"))?;
    h.host.set_focused(view, true);
    h.evaluate(view, "t.focus(); t.select(); true", None)?;
    h.host.editing_command(view, EditingCommand::Copy);
    let copied = h.wait_for("the page's copy", |event| match event {
        Event::Clipboard { text, .. } => Some(text.clone()),
        _ => None,
    })?;
    ensure(copied == "copied from the page", || {
        format!("the copy reported {copied:?}")
    })?;

    h.host.set_clipboard("pasted by command".to_owned());
    h.evaluate(view, "t.value = ''; t.focus(); true", None)?;
    h.host.editing_command(view, EditingCommand::Paste);
    value_is(h, view, "t.value", "pasted by command")?;

    h.host.set_clipboard("pasted by key".to_owned());
    h.evaluate(view, "t.value = ''; t.focus(); true", None)?;
    let v = |pressed| Key {
        pressed,
        keyval: 0x76,
        keycode: None,
        modifiers: Modifiers::CONTROL,
    };
    h.host.input(view, Input::Key(v(true)));
    h.host.input(view, Input::Key(v(false)));
    value_is(h, view, "t.value", "pasted by key")?;
    h.host.close_view(view);
    Ok(())
}

/// Two fields that write down the input they get, as `log`.
pub const FIELDS: &str = "<textarea id=a style='position:absolute;left:0;top:0;width:200px;height:80px'></textarea>\
     <textarea id=b style='position:absolute;left:0;top:100px;width:200px;height:80px'></textarea>";
const LOG: &str = "window.log = []; for (const kind of ['mousedown', 'mouseup', 'keydown', 'keyup', 'paste'])
  addEventListener(kind, (event) => log.push(kind + (event.key ?? '') + ':' + document.activeElement.id), true); true";
/// Draws a frame at each rendering update.
const ANIMATE: &str = "(function draw(n) { b.style.background = n % 2 ? 'red' : 'blue'; \
     requestAnimationFrame(() => draw(n + 1)); })(0); true";
const IN_A: (f64, f64) = (60.0, 30.0);
pub const IN_B: (f64, f64) = (60.0, 130.0);

/// A page of [`FIELDS`] with the keyboard.
pub fn fields(h: &Harness, javascript: bool) -> Result<ViewId, String> {
    let view = h.view(h.ephemeral(), Settings::overlay(javascript));
    h.load(view, page(FIELDS))?;
    h.host.set_focused(view, true);
    h.evaluate(view, LOG, None)?;
    Ok(view)
}

/// Keeps the page busy for `millis` at its next `event`, so that what follows it queues up in `WebKit`.
pub fn slow_next(h: &Harness, view: ViewId, event: &str, millis: u32) -> Outcome {
    let script = format!(
        "addEventListener('{event}', () => {{ const end = performance.now() + {millis}; while (performance.now() < end); }}, \
         {{ once: true }}); true"
    );
    h.evaluate(view, &script, None).map(drop)
}

pub fn type_key(h: &Harness, view: ViewId, keyval: u32, modifiers: Modifiers) {
    for pressed in [true, false] {
        let key = Key {
            pressed,
            keyval,
            keycode: None,
            modifiers,
        };
        h.host.input(view, Input::Key(key));
    }
}

pub fn type_char(h: &Harness, view: ViewId, char: char) {
    type_key(h, view, char.into(), Modifiers::empty());
}

/// A click on a field and what follows at once reach a busy page in that order, with and without scripts of its own:
/// the field takes the paste by key or by command or the input method's text, and the typed key after it.
pub fn input_after_a_click(h: &Harness, _: &Context) -> Outcome {
    for javascript in [true, false] {
        for by in ["key", "command", "input method"] {
            let view = fields(h, javascript)?;
            slow_next(h, view, "mousemove", 300)?;
            // two moves: WebKit sends the second one only once the page answered the first
            h.click(view, IN_B.0, IN_B.1);
            h.click(view, IN_A.0, IN_A.1);
            if by != "input method" {
                h.host.set_clipboard("given".to_owned());
            }
            match by {
                "key" => type_key(h, view, 0x76, Modifiers::CONTROL),
                "command" => h.host.editing_command(view, EditingCommand::Paste),
                _ => h.host.ime_commit(view, "given".to_owned()),
            }
            type_char(h, view, 'x');
            value_is(h, view, "a.value + '|' + b.value", "givenx|")
                .map_err(|error| format!("javascript {javascript}, by {by}: {error}"))?;
            h.host.close_view(view);
        }
    }
    Ok(())
}

/// Keys, a click on another field, more keys and a paste, all while the page is busy with the first key: each field
/// takes what was typed while it was the clicked one, and every release follows its press.
pub fn input_before_a_click(h: &Harness, _: &Context) -> Outcome {
    let view = fields(h, true)?;
    h.click(view, IN_A.0, IN_A.1);
    value_is(h, view, "log.join()", "mousedown:,mouseup:a")?;
    slow_next(h, view, "keydown", 300)?;
    type_char(h, view, 'x');
    type_char(h, view, 'y');
    h.click(view, IN_B.0, IN_B.1);
    type_char(h, view, 'z');
    h.host.set_clipboard("given".to_owned());
    h.host.editing_command(view, EditingCommand::Paste);
    value_is(h, view, "a.value + '|' + b.value", "xy|zgiven")?;
    value_is(
        h,
        view,
        "log.slice(2).join()",
        "keydownx:a,keyupx:a,keydowny:a,keyupy:a,mousedown:a,mouseup:b,keydownz:b,keyupz:b,paste:b",
    )?;
    h.host.close_view(view);
    Ok(())
}

/// A page that hangs for longer than a rendering update may take gets the input in order when it goes on, and the
/// app's script that came last sees the typed text. Each event has the time of the user's input, not of its delivery.
pub fn input_to_a_hung_page(h: &Harness, _: &Context) -> Outcome {
    let view = fields(h, true)?;
    h.evaluate(
        view,
        "addEventListener('keydown', (event) => { window.age = performance.now() - event.timeStamp; }); true",
        None,
    )?;
    slow_next(h, view, "mousemove", 2500)?;
    h.click(view, IN_B.0, IN_B.1);
    h.click(view, IN_A.0, IN_A.1);
    type_char(h, view, 'x');
    let typed = h.evaluate(view, "a.value", None)?;
    ensure(typed.as_deref() == Some("\"x\""), || {
        format!("the app's script saw {typed:?} in the field")
    })?;
    value_is(
        h,
        view,
        "log.join()",
        "mousedown:,mouseup:b,mousedown:b,mouseup:a,keydownx:a,keyupx:a",
    )?;
    let age = h.evaluate(view, "age", None)?;
    let old = age.as_deref().and_then(|age| age.parse::<f64>().ok());
    ensure(old.is_some_and(|age| age > 1500.0), || {
        format!("the key is {age:?} ms old")
    })?;
    h.host.close_view(view);
    Ok(())
}

/// A page whose frames nobody takes finishes no rendering update, and answers no pointer move for that long. The click
/// and the key after it still reach it at once, in order.
pub fn input_to_a_stalled_page(h: &Harness, _: &Context) -> Outcome {
    let view = fields(h, true)?;
    h.evaluate(view, ANIMATE, None)?;
    h.evaluate(
        view,
        "addEventListener('keydown', (event) => { window.age = performance.now() - event.timeStamp; }); true",
        None,
    )?;
    std::thread::sleep(std::time::Duration::from_millis(100));
    h.click(view, IN_B.0, IN_B.1);
    h.click(view, IN_A.0, IN_A.1);
    type_char(h, view, 'x');
    std::thread::sleep(std::time::Duration::from_secs(2));
    value_is(h, view, "a.value + '|' + b.value", "x|")?;
    key_waited_less_than(h, view, 1000.0)?;
    // the page draws what the reads above took, and then waits again
    std::thread::sleep(std::time::Duration::from_millis(200));
    press_after_moves(h, view);
    type_char(h, view, 'y');
    std::thread::sleep(std::time::Duration::from_secs(2));
    value_is(h, view, "String(a.value.length)", "2")?;
    key_waited_less_than(h, view, 2000.0)?;
    pointer_in_a(h, view, PointerKind::Up(Button::Primary), IN_A.0);
    h.host.close_view(view);
    Ok(())
}

fn key_waited_less_than(h: &Harness, view: ViewId, limit: f64) -> Outcome {
    let age = h.evaluate(view, "age", None)?;
    let waited = age.as_deref().and_then(|age| age.parse::<f64>().ok());
    ensure(waited.is_some_and(|age| age < limit), || {
        format!("the key waited {age:?} ms")
    })
}

/// A key while the button is still down comes after the press, which waits behind two pointer moves.
pub fn input_with_the_button_down(h: &Harness, _: &Context) -> Outcome {
    for javascript in [true, false] {
        let view = fields(h, javascript)?;
        h.click(view, IN_B.0, IN_B.1);
        value_is(h, view, "log.join()", "mousedown:,mouseup:b")?;
        for _ in 0..5 {
            key_with_the_button_down(h, view)?;
        }
        if javascript {
            let busy_moves = "addEventListener('mousemove', () => { const end = performance.now() + 1300; \
                              while (performance.now() < end); }); true";
            h.evaluate(view, busy_moves, None)?;
            key_with_the_button_down(h, view)?;
        }
        h.host.close_view(view);
    }
    Ok(())
}

fn key_with_the_button_down(h: &Harness, view: ViewId) -> Outcome {
    h.evaluate(view, "log.length = 0; document.activeElement.blur(); true", None)?;
    press_after_moves(h, view);
    type_char(h, view, 'x');
    value_is(h, view, "log.join()", "mousedown:,keydownx:a,keyupx:a")?;
    pointer_in_a(h, view, PointerKind::Up(Button::Primary), IN_A.0);
    value_is(h, view, "log.at(-1)", "mouseup:a")
}

/// Moves of which the page has one when the press comes, with one more behind it.
fn press_after_moves(h: &Harness, view: ViewId) {
    for x in [50.0, 55.0, IN_A.0] {
        pointer_in_a(h, view, PointerKind::Move, x);
    }
    pointer_in_a(h, view, PointerKind::Down(Button::Primary), IN_A.0);
}

fn pointer_in_a(h: &Harness, view: ViewId, kind: PointerKind, x: f64) {
    h.host.input(
        view,
        Input::Pointer(Pointer {
            kind,
            x,
            y: IN_A.1,
            modifiers: Modifiers::empty(),
        }),
    );
}

/// Pastes of one page that wait in the engine or in `WebKit` each bring the text that was handed over for them. Those in
/// the engine do so also when another page pastes meanwhile. A copy that waits before a paste gives that paste its text.
pub fn pastes_that_wait(h: &Harness, _: &Context) -> Outcome {
    let paste_by_key = |view, text: &str| {
        h.host.set_clipboard(text.to_owned());
        type_key(h, view, 0x76, Modifiers::CONTROL);
    };
    let other = fields(h, true)?;
    h.evaluate(other, "a.focus(); true", None)?;
    let view = fields(h, true)?;
    slow_next(h, view, "mousemove", 300)?;
    h.click(view, IN_B.0, IN_B.1);
    h.click(view, IN_A.0, IN_A.1);
    h.host.set_clipboard("one ".to_owned());
    h.host.editing_command(view, EditingCommand::Paste);
    paste_by_key(view, "two");
    paste_by_key(other, "other");
    value_is(h, other, "a.value", "other")?;
    value_is(h, view, "a.value + '|' + b.value", "one two|")?;

    h.evaluate(view, "a.value = ''; true", None)?;
    slow_next(h, view, "keydown", 300)?;
    paste_by_key(view, "three ");
    paste_by_key(view, "four");
    value_is(h, view, "a.value", "three four")?;

    h.evaluate(view, "a.value = 'copied '; true", None)?;
    slow_next(h, view, "mousemove", 300)?;
    h.click(view, IN_B.0, IN_B.1);
    h.click(view, IN_A.0, IN_A.1);
    type_key(h, view, 0x61, Modifiers::CONTROL);
    type_key(h, view, 0x63, Modifiers::CONTROL);
    paste_by_key(view, "stale");
    paste_by_key(view, "stale");
    value_is(h, view, "a.value", "copied copied ")?;
    h.host.close_view(other);
    h.host.close_view(view);
    Ok(())
}

/// A page of [`FIELDS`] with the keyboard, each document of which reports its keys ([`wait_with_keys`]).
fn reporting_fields(h: &Harness) -> Result<ViewId, String> {
    let handler = MessageHandler {
        name: "keys".to_owned(),
        world: None,
    };
    let report = UserScript {
        source: "for (const kind of ['keydown', 'keyup']) addEventListener(kind, (event) => \
                 { webkit.messageHandlers.keys.postMessage({ key: kind + event.key }).catch(() => {}); }, true);"
            .to_owned(),
        time: InjectionTime::Start,
        world: None,
        all_frames: false,
    };
    let view = h.bridged_view(h.ephemeral(), Settings::overlay(true), handler, vec![report]);
    h.load(view, page(FIELDS))?;
    h.host.set_focused(view, true);
    Ok(view)
}

/// Waits for an event that `last` takes, and adds the keys that `view` reports until then to `keys`.
fn wait_with_keys(
    h: &Harness,
    view: ViewId,
    keys: &mut Vec<String>,
    what: &str,
    last: impl Fn(&Event, &[String]) -> bool,
) -> Outcome {
    let waited = h.wait_for(what, |event| {
        if let Event::ScriptMessage(message) = event
            && message.view == view
            && let Some(key) = message.body.as_deref().and_then(|body| body.split('"').nth(3))
        {
            keys.push(key.to_owned());
        }
        last(event, keys).then_some(())
    });
    waited.map_err(|error| format!("{error}, after the keys {keys:?}"))
}

/// Loads a document with `start`, and returns the keys that the page reported until its end.
fn keys_over_a_load(h: &Harness, view: ViewId, start: impl FnOnce()) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    start();
    wait_with_keys(
        h,
        view,
        &mut keys,
        "the end of the load",
        |event, _| matches!(event, Event::Load { view: id, event: LoadEvent::Finished } if *id == view),
    )?;
    Ok(keys)
}

/// Types `text` into the document that `view` shows now; `keys` then has all keys that the page got.
fn type_into_the_new_document(h: &Harness, view: ViewId, keys: &mut Vec<String>, text: &str) -> Outcome {
    let focused = h.evaluate(view, "a.focus(); document.activeElement.id", None)?;
    ensure(focused.as_deref() == Some("\"a\""), || {
        format!("the focus is on {focused:?}")
    })?;
    text.chars().for_each(|char| type_char(h, view, char));
    let end = text.chars().last().map(|char| format!("keyup{char}"));
    wait_with_keys(h, view, keys, "the last key", |_, keys| keys.last() == end.as_ref())
}

/// A new document while input waits behind a click: the old or the new one gets each key, once and in order, and the
/// new one gets the keys typed after it. The document comes from the same place, from a server, which gives the page
/// another web process, or from a reload.
pub fn input_over_a_navigation(h: &Harness, context: &Context) -> Outcome {
    let server = ngterm_wpe::Load::Uri(format!("{}/fields", context.server.origin));
    for (from, load) in [
        ("a page", Some(page(FIELDS))),
        ("a server", Some(server)),
        ("a reload", None),
    ] {
        let view = reporting_fields(h)?;
        slow_next(h, view, "mousemove", 300)?;
        h.click(view, IN_B.0, IN_B.1);
        h.click(view, IN_A.0, IN_A.1);
        type_char(h, view, 'x');
        let mut keys = keys_over_a_load(h, view, || match load {
            Some(load) => h.host.load(view, load),
            None => h.host.reload(view),
        })?;
        type_into_the_new_document(h, view, &mut keys, "yz").map_err(|error| format!("{from}: {error}"))?;
        ensure(
            keys == ["keydownx", "keyupx", "keydowny", "keyupy", "keydownz", "keyupz"],
            || format!("{from}: the page got {keys:?}"),
        )?;
        h.host.close_view(view);
    }
    Ok(())
}

/// Input that waits behind a click goes with the web process that had the click: the next page does not get it, and
/// takes its own keys. A page closed with input waiting leaves the others alone.
pub fn input_to_a_lost_page(h: &Harness, _: &Context) -> Outcome {
    let closed = fields(h, true)?;
    slow_next(h, closed, "mousemove", 300)?;
    h.click(closed, IN_A.0, IN_A.1);
    type_char(h, closed, 'x');
    h.host.close_view(closed);

    let before = crate::web_processes();
    let view = reporting_fields(h)?;
    let own: Vec<u32> = crate::web_processes()
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect();
    slow_next(h, view, "mousemove", 60_000)?;
    h.click(view, IN_A.0, IN_A.1);
    type_char(h, view, 'x');
    let script = h.host.evaluate(view, "1".to_owned(), None);
    h.idle(std::time::Duration::from_millis(200), |_| None)?;
    for pid in own.into_iter().filter_map(|pid| i32::try_from(pid).ok()) {
        // SAFETY: `kill` only sends a signal, to a web process of this test's engine.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    h.wait_for("the end of the web process", |event| match event {
        Event::WebProcessTerminated { view: id, .. } if *id == view => Some(()),
        _ => None,
    })?;
    let mut keys = keys_over_a_load(h, view, || h.host.load(view, page(FIELDS)))?;
    let answer = script.try_recv();
    ensure(matches!(answer, Ok(Err(_))), || {
        format!("the script held with the input was answered {answer:?}")
    })?;
    type_into_the_new_document(h, view, &mut keys, "y")?;
    ensure(keys == ["keydowny", "keyupy"], || format!("the next page got {keys:?}"))?;
    h.host.close_view(view);
    Ok(())
}

/// Scheme answers and pastes larger than the worker's queue holds in its working set (64 MiB), each followed at once
/// by more commands, leave the transport up: the page loads, takes the paste that follows them by key, and evaluates.
pub fn large_payloads(h: &Harness, _: &Context) -> Outcome {
    const LARGE: usize = (64 << 20) + (1 << 20);
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    let uri = format!("{SCHEME}://large/index.html");
    h.host.load(view, ngterm_wpe::Load::Uri(uri.clone()));
    let document = h.scheme_request(|request| request.uri == uri)?;
    h.host.finish_scheme_request(
        document.token,
        SchemeResponse::Bytes {
            data: b"<body style='margin:0'><textarea id=t></textarea><img src='a.bin'><img src='b.bin'></body>"
                .to_vec(),
            mime: "text/html".to_owned(),
        },
    );
    let mut reads = Vec::new();
    let reads = h.wait_for("both large reads", |event| {
        if let Event::SchemeRequest(request) = event
            && matches!(request.uri.rsplit('/').next(), Some("a.bin" | "b.bin"))
        {
            reads.push(request.token);
        }
        (reads.len() == 2).then(|| reads.clone())
    })?;
    // both answers at once (the second waits while the writer still copies the first), input right behind them
    for token in reads {
        h.host.finish_scheme_request(
            token,
            SchemeResponse::Bytes {
                data: vec![0; LARGE],
                mime: "application/octet-stream".to_owned(),
            },
        );
    }
    h.host.set_focused(view, true);
    h.finished(view)?;
    h.evaluate(view, "t.focus(); true", None)?;
    let large = "l".repeat(LARGE);
    for _ in 0..2 {
        h.host.set_clipboard(large.clone());
        h.host.set_clipboard("pasted after the large ones".to_owned());
    }
    drop(large);
    let v = |pressed| Key {
        pressed,
        keyval: 0x76,
        keycode: None,
        modifiers: Modifiers::CONTROL,
    };
    h.host.input(view, Input::Key(v(true)));
    h.host.input(view, Input::Key(v(false)));
    value_is(h, view, "t.value", "pasted after the large ones")?;
    h.host.close_view(view);
    Ok(())
}

/// Waits until `expression` in `view` reads the string `expected`.
pub fn value_is(h: &Harness, view: ViewId, expression: &str, expected: &str) -> Outcome {
    let wanted = serde_json_string(expected);
    let mut last = None;
    for _ in 0..200 {
        let value = h.evaluate(view, expression, None)?;
        if value.as_deref() == Some(wanted.as_str()) {
            return Ok(());
        }
        last = value;
        h.idle(std::time::Duration::from_millis(20), |_| None)?;
    }
    Err(format!("{expression} reads {last:?}, not {wanted}"))
}

/// `text` as a JSON string, as the engine's evaluation spells a string value.
fn serde_json_string(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// A click on a `<select>` reports its popup with every row; the consumer's choice changes the select, and a popup
/// closed unanswered leaves it.
pub fn option_menu(h: &Harness, _: &Context) -> Outcome {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(
        view,
        page(
            "<select id=s style='position:absolute;left:20px;top:30px;width:120px;height:30px'>\
             <option>one<optgroup label=more><option>two<option disabled>three</optgroup></select>",
        ),
    )?;
    h.host.set_focused(view, true);
    h.click(view, 40.0, 40.0);
    let menu = h.wait_for("the select's popup", |event| match event {
        Event::OptionMenu(menu) if menu.view == view => Some(menu.clone()),
        _ => None,
    })?;
    let rows: Vec<(&str, OptionKind, bool, bool)> = menu
        .items
        .iter()
        .map(|item| (item.label.as_str(), item.kind, item.enabled, item.selected))
        .collect();
    ensure(
        rows == [
            ("one", OptionKind::Option, true, true),
            ("more", OptionKind::GroupLabel, false, false),
            ("two", OptionKind::GroupChild, true, false),
            ("three", OptionKind::GroupChild, false, false),
        ],
        || format!("the popup's rows are {rows:?}"),
    )?;
    ensure(menu.area.x == 20 && menu.area.y == 30 && menu.area.width == 120, || {
        format!("the popup is placed by {:?}", menu.area)
    })?;
    h.host.choose_option(menu.token, Some(2));
    value_is(h, view, "s.options[s.selectedIndex].text", "two")?;

    h.click(view, 40.0, 40.0);
    let again = h.wait_for("the popup again", |event| match event {
        Event::OptionMenu(menu) if menu.view == view => Some(menu.clone()),
        _ => None,
    })?;
    h.host.choose_option(again.token, None);
    h.idle(std::time::Duration::from_millis(200), |_| None)?;
    value_is(h, view, "s.options[s.selectedIndex].text", "two")?;
    h.host.close_view(view);
    Ok(())
}

/// A right-click reports what lies under it, and `WebKit` shows no menu of its own.
pub fn context_menu(h: &Harness, _: &Context) -> Outcome {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(
        view,
        page(
            "<a href='https://link.invalid/x' style='position:absolute;left:0;top:0;width:100px;height:40px;\
             display:block'>link</a><input id=i style='position:absolute;left:0;top:80px;width:100px'>",
        ),
    )?;
    h.host.set_focused(view, true);
    let link = right_click(h, view, 20.0, 20.0)?;
    ensure(
        link.link.as_deref() == Some("https://link.invalid/x") && !link.editable,
        || format!("over the link: {link:?}"),
    )?;
    let field = right_click(h, view, 20.0, 90.0)?;
    ensure(field.editable && field.link.is_none(), || {
        format!("over the field: {field:?}")
    })?;
    ensure((field.x, field.y) == (20, 90), || {
        format!("the menu was asked for at ({}, {})", field.x, field.y)
    })?;
    h.host.close_view(view);
    Ok(())
}

fn right_click(h: &Harness, view: ViewId, x: f64, y: f64) -> Result<ngterm_wpe::ContextMenu, String> {
    let pointer = |kind| {
        Input::Pointer(Pointer {
            kind,
            x,
            y,
            modifiers: Modifiers::empty(),
        })
    };
    h.host.input(view, pointer(PointerKind::Move));
    h.host.input(view, pointer(PointerKind::Down(Button::Secondary)));
    h.host.input(view, pointer(PointerKind::Up(Button::Secondary)));
    h.wait_for("a context menu", |event| match event {
        Event::ContextMenu(menu) if menu.view == view => Some(menu.clone()),
        _ => None,
    })
}

/// `requestAnimationFrame` runs at a display's rate while the consumer presents every frame: a page animates.
pub fn animation_frames(h: &Harness, _: &Context) -> Outcome {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(
        view,
        page(
            "<canvas id=c width=64 height=64></canvas><script>window.n = 0; const g = c.getContext('2d');\
             function draw() { window.n++; g.fillStyle = window.n % 2 ? '#c03030' : '#3030c0';\
             g.fillRect(0, 0, 64, 64); requestAnimationFrame(draw); } requestAnimationFrame(draw);</script>",
        ),
    )?;
    h.idle(std::time::Duration::from_secs(1), |_| None)?;
    let frames = h
        .evaluate(view, "window.n", None)?
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or_default();
    h.host.close_view(view);
    ensure(frames >= 30, || format!("{frames} animation frames in a second"))
}

/// An input method's composition shows in the focused field as a composition, and its commit lands as text.
pub fn input_method(h: &Harness, _: &Context) -> Outcome {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(
        view,
        page(
            "<input id=i><script>i.addEventListener('compositionstart', () => { document.title = 'composing'; });\
             i.addEventListener('compositionend', e => { document.title = 'composed:' + e.data; });</script>",
        ),
    )?;
    h.host.set_focused(view, true);
    h.evaluate(view, "i.focus(); true", None)?;
    h.click(view, 10.0, 10.0);
    h.host.ime_preedit(view, "にほ".to_owned(), 2);
    h.title(view, "composing")?;
    h.host.ime_commit(view, "日本".to_owned());
    value_is(h, view, "i.value", "日本")?;
    h.title(view, "composed:日本")?;
    h.host.close_view(view);
    Ok(())
}
