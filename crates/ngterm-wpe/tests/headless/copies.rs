//! The cases for a paste directly after a copy (`engine::copies`), in the same page and in another one.

use std::time::{Duration, Instant};

use ngterm_wpe::{EditingCommand, Event, Modifiers, ViewId};

use crate::cases::Context;
use crate::interaction::{IN_B, fields, slow_next, type_char, type_key, value_is};
use crate::support::{Harness, Outcome, ensure};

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
