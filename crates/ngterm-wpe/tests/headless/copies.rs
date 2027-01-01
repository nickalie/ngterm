//! The cases for a paste directly after a copy (`engine::copies`), in the same page and in another one, and for the wheel
//! while a button is down (`engine::order`).

use std::time::{Duration, Instant};

use ngterm_wpe::{Button, EditingCommand, Event, Input, Modifiers, Pointer, PointerKind, Scroll, Settings, ViewId};

use crate::cases::Context;
use crate::interaction::{IN_B, fields, slow_next, type_char, type_key, value_is};
use crate::support::{Harness, Outcome, ensure, page};

const COPY: u32 = 0x63;
const CUT: u32 = 0x78;
const PASTE: u32 = 0x76;

/// A page whose first field has `text`, all of it selected.
fn selected(h: &Harness, text: &str) -> Result<ViewId, String> {
    let view = fields(h, true)?;
    select(h, view, text)?;
    Ok(view)
}

fn select(h: &Harness, view: ViewId, text: &str) -> Outcome {
    h.evaluate(view, &format!("a.value = '{text}'; a.focus(); a.select(); true"), None)
        .map(drop)
}

/// A page whose first field has the caret.
fn empty(h: &Harness) -> Result<ViewId, String> {
    selected(h, "")
}

fn chord(h: &Harness, view: ViewId, key: u32) {
    type_key(h, view, key, Modifiers::CONTROL);
}

/// Hands the desktop's `text` over and pastes by key, as the app does.
fn paste(h: &Harness, view: ViewId, text: &str) {
    h.host.set_clipboard(text.to_owned());
    chord(h, view, PASTE);
}

/// The next copy of a page, which the desktop then has.
fn copied(h: &Harness, text: &str) -> Outcome {
    h.wait_for("the page's copy", |event| match event {
        Event::Clipboard { text: copy, .. } if copy == text => Some(()),
        _ => None,
    })
}

/// A paste with no wait after a copy, a cut or the command of a context menu gets that text in the same page and in
/// another one, while the page is idle and while it is busy. The desktop still has the old text at the paste.
pub fn paste_after_a_copy(h: &Harness, _: &Context) -> Outcome {
    for busy in [0, 300] {
        for by in ["copy", "cut", "copy command", "cut command"] {
            let note = |error| format!("busy for {busy} ms, by {by}: {error}");
            let view = selected(h, "new")?;
            let other = empty(h)?;
            if busy > 0 {
                slow_next(h, view, "keydown", busy)?;
                type_key(h, view, 0xffe3, Modifiers::empty());
            }
            match by {
                "copy" => chord(h, view, COPY),
                "cut" => chord(h, view, CUT),
                "copy command" => h.host.editing_command(view, EditingCommand::Copy),
                _ => h.host.editing_command(view, EditingCommand::Cut),
            }
            paste(h, other, "OLD");
            type_char(h, other, 'x');
            h.click(view, IN_B.0, IN_B.1);
            paste(h, view, "OLD");
            value_is(h, other, "a.value", "newx").map_err(note)?;
            value_is(h, view, "b.value", "new").map_err(note)?;
            h.host.close_view(view);
            h.host.close_view(other);
        }
    }
    Ok(())
}

/// The copy is done, but the app read the desktop before it heard of it. A copy that the desktop gets after that wins.
pub fn paste_before_the_desktop_has_the_copy(h: &Harness, _: &Context) -> Outcome {
    let view = selected(h, "new")?;
    chord(h, view, COPY);
    // nobody takes the engine's events meanwhile
    std::thread::sleep(Duration::from_millis(300));
    paste(h, view, "OLD");
    h.host.set_primary("primary".to_owned());
    h.host.editing_command(view, EditingCommand::Paste);
    paste(h, view, "OLD");
    value_is(h, view, "a.value", "newprimarynew")?;
    copied(h, "new")?;
    paste(h, view, "+later");
    value_is(h, view, "a.value", "newprimarynew+later")?;
    h.host.close_view(view);
    Ok(())
}

/// A page that hangs before its copy holds a paste into another page for about a second, and that paste then brings the
/// desktop's text. The next one goes at once, and so does one for a copy that goes with its page.
pub fn paste_after_a_copy_that_does_not_come(h: &Harness, _: &Context) -> Outcome {
    let view = selected(h, "new")?;
    let other = empty(h)?;
    let hang = || -> Outcome {
        slow_next(h, view, "keydown", 4000)?;
        chord(h, view, COPY);
        Ok(())
    };
    hang()?;
    let started = Instant::now();
    paste(h, other, "OLD");
    type_char(h, other, 'x');
    value_is(h, other, "a.value", "OLDx")?;
    let waited = started.elapsed();
    ensure((800..2500).contains(&waited.as_millis()), || {
        format!("the paste came after {waited:?}")
    })?;
    let started = Instant::now();
    paste(h, other, "OLD");
    value_is(h, other, "a.value", "OLDxOLD")?;
    let waited = started.elapsed();
    ensure(waited < Duration::from_millis(600), || {
        format!("the next paste came after {waited:?}")
    })?;
    copied(h, "new")?;

    hang()?;
    paste(h, other, "-");
    let started = Instant::now();
    h.host.close_view(view);
    value_is(h, other, "a.value", "OLDxOLD-")?;
    let waited = started.elapsed();
    ensure(waited < Duration::from_millis(600), || {
        format!("the paste came {waited:?} after the page went")
    })?;
    h.host.close_view(other);
    Ok(())
}

/// A paste keeps its text when the user copies in another page after it, whatever still holds the paste: keys of its
/// page before it, its page that did not read the clipboard for a long time, or a copy of a third page before it.
pub fn copy_after_a_paste(h: &Harness, _: &Context) -> Outcome {
    for by in ["key", "command"] {
        let view = empty(h)?;
        let other = selected(h, "later")?;
        if by == "key" {
            slow_next(h, view, "keydown", 1200)?;
            paste(h, view, "one");
        } else {
            slow_next(h, view, "mousemove", 1200)?;
            pointer(h, view, PointerKind::Move, Modifiers::empty());
            h.host.set_clipboard("one".to_owned());
            h.host.editing_command(view, EditingCommand::Paste);
        }
        chord(h, other, COPY);
        value_is(h, view, "a.value", "one").map_err(|error| format!("by {by}: {error}"))?;
        copied(h, "later")?;
        h.host.close_view(view);
        h.host.close_view(other);
    }

    let first = selected(h, "new")?;
    let view = empty(h)?;
    let other = selected(h, "later")?;
    slow_next(h, first, "keydown", 300)?;
    chord(h, first, COPY);
    paste(h, view, "OLD");
    chord(h, other, COPY);
    value_is(h, view, "a.value", "new")?;
    copied(h, "later")?;
    for view in [first, view, other] {
        h.host.close_view(view);
    }
    Ok(())
}

/// Of the copies in a busy page and then in an idle one, a paste brings the last. The desktop has it at the end too, also
/// when the busy page comes too late.
pub fn copies_in_two_pages(h: &Harness, _: &Context) -> Outcome {
    for busy in [300, 1500] {
        let note = |error| format!("busy for {busy} ms: {error}");
        let first = selected(h, "first")?;
        let second = selected(h, "second")?;
        let view = empty(h)?;
        slow_next(h, first, "keydown", busy)?;
        chord(h, first, COPY);
        chord(h, second, COPY);
        paste(h, view, "OLD");
        value_is(h, view, "a.value", "second").map_err(note)?;
        for text in if busy == 300 {
            ["first", "second"]
        } else {
            ["second", "first"]
        } {
            copied(h, text).map_err(note)?;
        }
        if busy > 300 {
            copied(h, "second").map_err(note)?;
        }
        for view in [first, second, view] {
            h.host.close_view(view);
        }
    }
    Ok(())
}

/// A paste brings text only, also when the copy with its style is not on the desktop yet.
pub fn paste_after_a_styled_copy(h: &Harness, _: &Context) -> Outcome {
    let view = empty(h)?;
    h.evaluate(
        view,
        "document.body.innerHTML = '<div id=from><b>bold</b></div><div id=to contenteditable></div>'; \
         getSelection().selectAllChildren(document.getElementById('from')); \
         addEventListener('keyup', () => document.getElementById('to').focus(), { once: true }); true",
        None,
    )?;
    chord(h, view, COPY);
    // nobody takes the engine's events meanwhile
    std::thread::sleep(Duration::from_millis(300));
    paste(h, view, "OLD");
    value_is(h, view, "document.getElementById('to').innerHTML", "bold")?;
    h.host.close_view(view);
    Ok(())
}

const IN_BUTTON: (f64, f64) = (50.0, 40.0);
const RED: (u8, u8, u8) = (0xc0, 0x30, 0x30);
const BLUE: (u8, u8, u8) = (0x30, 0x30, 0xc0);

/// A button at the top of a long page, red for the first 300 pixels below it and blue after that.
fn long_page(h: &Harness) -> Result<ViewId, String> {
    let view = h.view(h.ephemeral(), Settings::overlay(true));
    h.load(
        view,
        page(
            "<style>body{margin:0;height:3000px;background:linear-gradient(#c03030 300px, #3030c0 300px)}</style>\
             <button id=go style='position:absolute;left:0;top:20px;width:100px;height:40px'>go</button>\
             <script>window.log = []; for (const kind of ['mousedown', 'mouseup'])\
             addEventListener(kind, (event) => log.push(kind + ':' + event.target.id), true);</script>",
        ),
    )?;
    h.pixel_frame(view, 200, 200, RED)?;
    h.host.set_focused(view, true);
    Ok(view)
}

fn pointer(h: &Harness, view: ViewId, kind: PointerKind, modifiers: Modifiers) {
    let (x, y) = IN_BUTTON;
    h.host.input(view, Input::Pointer(Pointer { kind, x, y, modifiers }));
}

fn wheel(h: &Harness, view: ViewId, modifiers: Modifiers) {
    h.host.input(
        view,
        Input::Scroll(Scroll {
            x: 200.0,
            y: 200.0,
            delta_x: 0.0,
            delta_y: -5.0,
            precise: false,
            stop: false,
            modifiers,
        }),
    );
}

/// A busy page scrolls for a wheel turned between a press and its release only after the press hit the control.
pub fn wheel_with_the_button_down(h: &Harness, _: &Context) -> Outcome {
    for moves in [1, 3] {
        let view = long_page(h)?;
        slow_next(h, view, "mousemove", 300)?;
        for _ in 0..moves {
            pointer(h, view, PointerKind::Move, Modifiers::empty());
        }
        pointer(h, view, PointerKind::Down(Button::Primary), Modifiers::empty());
        wheel(h, view, Modifiers::BUTTON1);
        pointer(h, view, PointerKind::Up(Button::Primary), Modifiers::BUTTON1);
        value_is(h, view, "log[0] + (log.length > 1 && scrollY > 0)", "mousedown:gotrue")
            .map_err(|error| format!("after {moves} moves: {error}"))?;
        h.host.close_view(view);
    }
    Ok(())
}

/// The wheel with no button down scrolls a page that hangs, also behind a click that the page did not answer.
pub fn wheel_on_a_page_that_hangs(h: &Harness, _: &Context) -> Outcome {
    for click in [false, true] {
        let view = long_page(h)?;
        slow_next(h, view, "mousemove", 3000)?;
        pointer(h, view, PointerKind::Move, Modifiers::empty());
        std::thread::sleep(Duration::from_millis(200));
        if click {
            pointer(h, view, PointerKind::Down(Button::Primary), Modifiers::empty());
            pointer(h, view, PointerKind::Up(Button::Primary), Modifiers::empty());
        }
        let started = Instant::now();
        wheel(h, view, Modifiers::empty());
        h.showing(view, 200, 200, BLUE)?;
        let waited = started.elapsed();
        println!("  a wheel turn on a page that hangs, click {click}: {waited:?}");
        ensure(waited < Duration::from_millis(1500), || {
            format!("click {click}: the page scrolled after {waited:?}")
        })?;
        h.host.close_view(view);
    }
    Ok(())
}
