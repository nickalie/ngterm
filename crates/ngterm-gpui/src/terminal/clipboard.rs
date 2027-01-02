//! A program's own clipboard access (OSC 52, the Kitty clipboard protocol) under `clipboard-read` / `clipboard-write`
//! and the prompt that gates it (upstream's `ClipboardPromptController.swift`, the GTK build's `clipboard.rs`).
//!
//! - A read is answered from the location's store (`selection_clipboard.rs`: the system clipboard, or the selection
//!   clipboard, which is the primary selection on Linux), text only; a listing of the types needs no consent. The
//!   pane's reader waits for the answer, so every read is answered: allowed with the text (none when the clipboard
//!   holds none), refused as denied.
//! - A write keeps the text representation (the GTK build served text only too).
//! - `allow` performs, `deny` refuses silently, `ask` (the default for reads) goes to the prompt. One app-run
//!   [`ClipboardPromptPolicy`] remembers a "this session" choice per direction across every terminal. Requests from
//!   the same terminal for the same direction wait behind its one open prompt, so a program looping OSC 52 cannot stack
//!   prompts, while another terminal always gets its own (one Allow never authorizes another terminal's access).
//! - The prompt is upstream's warning alert over the requesting terminal's window ([`crate::modal::open_alert`]):
//!   the heading and message for the direction, Deny (Escape) and Allow (the default, Return), and the "Don't ask
//!   again this session" check, which remembers the answer for the direction. A terminal with no window to ask in is
//!   refused.
//!
//! The Kitty clipboard protocol (OSC 5522, Ghostty 83fb956's `Surface.zig` `kitty_read`/`kitty_write` and the GTK
//! and macOS apprts) goes through the native clipboard per MIME type (`selection_clipboard.rs`) and its own consent:
//!
//! - A listing reads no data and never prompts. A read gathers each requested representation (at most four, in the
//!   program's order, skipping the absent ones) and the listing when asked; a read with no types, or with nothing to
//!   serve and no listing, never prompts either. `deny` refuses (EPERM), `allow` and a session grant from the core
//!   (`granted`, Task 14's token grants) serve at once, `ask` prompts with a preview of exactly what would be disclosed.
//!   After an Allow, Linux and Windows read the clipboard again (GTK reruns the read with the confirmation attached);
//!   macOS serves the snapshot it showed.
//! - A write puts every committed representation on the clipboard, an image-only one included; an empty transaction
//!   clears it. It completes DONE only after the native write, EPERM when refused, ENOSYS where the OS has no such
//!   clipboard, EIO when the clipboard refused it.
//! - The Kitty prompt shows its "remember" check only for a request with a password, and an Allow with it checked asks
//!   the core for a grant (`remember`); a denial is never remembered. The app-run per-direction memory stays OSC 52's
//!   alone. The program's self-reported `name` is never shown: the prompt's words are fixed, and the preview shows
//!   only the data.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{App, ClipboardItem, Context, Entity, Global};
use ngterm_core::clipboard_policy::{ClipboardAccess, ClipboardDecision, ClipboardPromptPolicy};
use ngterm_core::ghostty_config::ClipboardAccess as ConfigAccess;
use ngterm_term::{
    ClipboardAnswer, ClipboardContent, ClipboardLocation, ClipboardPermissionScope, ClipboardReadRequest,
    ClipboardWrite, ClipboardWriteResult, PaneEvent, ReadScope, WriteCompletion,
};

use super::selection_clipboard::{self, MimeFailure};

use super::{Shared, Terminal, clipboard_preview};

const TEXT: &str = "text/plain";

/// The prompt's buttons, left to right: Deny, then Allow.
const DENY: &str = "Deny";
const ALLOW: &str = "Allow";
/// The prompt's check, which remembers the answer for the session (upstream's suppression button).
pub const REMEMBER: &str = "Don't ask again this session";
/// The Kitty prompt's check, which asks for a grant for the program's password in this terminal.
pub const KITTY_REMEMBER: &str = "Don't ask again for this program in this terminal";
/// Whether an allowed Kitty read reads the clipboard again (GTK) rather than serving what the prompt showed (macOS).
const REREAD_AFTER_ALLOW: bool = !cfg!(target_os = "macos");

/// The Kitty prompt for `access`: the same words as OSC 52's, and the grant check only when the request can be
/// remembered (it named a password).
#[must_use]
pub fn kitty_alert(access: ClipboardAccess, can_remember: bool) -> crate::modal::AlertSpec {
    let mut spec = prompt_alert(access);
    spec.checks = if can_remember {
        vec![crate::modal::AlertCheck::new(KITTY_REMEMBER)]
    } else {
        Vec::new()
    };
    spec
}

/// The prompt for `access` (upstream's `presentPrompt`).
#[must_use]
pub fn prompt_alert(access: ClipboardAccess) -> crate::modal::AlertSpec {
    let (heading, body) = prompt_text(access);
    crate::modal::AlertSpec {
        heading: heading.to_owned(),
        body: body.to_owned(),
        buttons: vec![
            crate::modal::AlertButton::cancel(DENY),
            crate::modal::AlertButton::plain(ALLOW).as_default().suggested(),
        ],
        checks: vec![crate::modal::AlertCheck::new(REMEMBER)],
        field: None,
    }
}

/// Upstream's heading and message for a direction.
#[must_use]
pub fn prompt_text(access: ClipboardAccess) -> (&'static str, &'static str) {
    match access {
        ClipboardAccess::Read => (
            "Allow a program to read the clipboard?",
            "A program running in the terminal is trying to read your clipboard contents, which could expose \
             passwords or other copied data.",
        ),
        ClipboardAccess::Write => (
            "Allow a program to set the clipboard?",
            "A program running in the terminal is trying to replace your clipboard contents.",
        ),
    }
}

/// One open prompt per direction and requesting terminal (its surface key, never reused).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PromptKey {
    access: ClipboardAccess,
    terminal: u64,
}

type Waiter = Box<dyn FnOnce(bool, &mut App)>;

struct OpenPrompt {
    id: u64,
    waiters: Vec<Waiter>,
}

/// What became of a request.
enum Admission {
    Decided(Waiter, bool),
    Prompt(u64),
    Queued,
}

/// The session's remembered choices and the open prompts.
#[derive(Default)]
pub struct ClipboardPrompts {
    policy: ClipboardPromptPolicy,
    open: HashMap<PromptKey, OpenPrompt>,
    next_id: u64,
}

impl Global for ClipboardPrompts {}

impl ClipboardPrompts {
    fn admit(&mut self, key: PromptKey, waiter: Waiter) -> Admission {
        match self.policy.decision(key.access) {
            ClipboardDecision::Allow => return Admission::Decided(waiter, true),
            ClipboardDecision::Deny => return Admission::Decided(waiter, false),
            ClipboardDecision::Prompt => {}
        }
        if let Some(open) = self.open.get_mut(&key) {
            open.waiters.push(waiter);
            return Admission::Queued;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.open.insert(
            key,
            OpenPrompt {
                id,
                waiters: vec![waiter],
            },
        );
        Admission::Prompt(id)
    }

    /// The user answered prompt `id` of `key`: remembers the choice when asked to and hands back its waiters.
    fn answer(&mut self, key: PromptKey, id: u64, allowed: bool, remember: bool) -> Vec<Waiter> {
        if self.open.get(&key).is_none_or(|open| open.id != id) {
            return Vec::new();
        }
        if remember {
            self.policy.remember(key.access, allowed);
        }
        self.open.remove(&key).map(|open| open.waiters).unwrap_or_default()
    }

    /// The remembered decision for `access` (tests).
    #[must_use]
    pub fn decision(&self, access: ClipboardAccess) -> ClipboardDecision {
        self.policy.decision(access)
    }
}

/// Handles a pane event that is a program's clipboard access; whether it was one.
pub(super) fn handle(shared: &Rc<Shared>, event: &PaneEvent, cx: &mut Context<Terminal>) -> bool {
    match event {
        PaneEvent::ClipboardWrite(write) => {
            on_write(shared, write, cx);
            true
        }
        PaneEvent::ClipboardRead(read) => {
            on_read(shared, read, cx);
            true
        }
        _ => false,
    }
}

fn read_text(location: ClipboardLocation, cx: &App) -> Option<String> {
    super::selection_clipboard::read(location, cx).and_then(|item| item.text())
}

fn on_read(shared: &Rc<Shared>, read: &ClipboardReadRequest, cx: &mut App) {
    if read.permission_scope == ClipboardPermissionScope::Kitty {
        kitty_read(shared, read, cx);
        return;
    }
    let (id, location) = (read.id, read.location);
    let answer = move |shared: &Shared, allowed: bool, cx: &App| {
        let answer = if allowed {
            ClipboardAnswer::Text(read_text(location, cx))
        } else {
            ClipboardAnswer::Denied
        };
        if let Some(pane) = shared.pane() {
            pane.answer_clipboard_read(id, answer);
        }
    };
    if read.scope == ReadScope::ListOnly {
        answer(shared, true, cx);
        return;
    }
    match shared.config().clipboard.read {
        ConfigAccess::Allow => answer(shared, true, cx),
        ConfigAccess::Deny => answer(shared, false, cx),
        ConfigAccess::Ask => {
            let requester = Rc::clone(shared);
            request(
                ClipboardAccess::Read,
                shared,
                cx,
                Box::new(move |allowed, cx| answer(&requester, allowed, cx)),
            );
        }
    }
}

fn on_write(shared: &Rc<Shared>, write: &ClipboardWrite, cx: &mut App) {
    if write.permission_scope == ClipboardPermissionScope::Kitty {
        kitty_write(shared, write, cx);
        return;
    }
    let text = if write.contents.is_empty() {
        Some(String::new())
    } else {
        write
            .contents
            .iter()
            .find(|content| content.mime == TEXT || content.mime.starts_with("text/plain;"))
            .map(|content| String::from_utf8_lossy(&content.data).into_owned())
    };
    let Some(text) = text else {
        complete_write(shared, write.id, ClipboardWriteResult::Unsupported);
        return;
    };
    let location = write.location;
    let id = write.id;
    let requester = Rc::clone(shared);
    let perform = move |allowed: bool, cx: &mut App| {
        let status = if allowed {
            super::selection_clipboard::write(location, ClipboardItem::new_string(text), cx);
            ClipboardWriteResult::Success
        } else {
            ClipboardWriteResult::Denied
        };
        complete_write(&requester, id, status);
    };
    match shared.config().clipboard.write {
        ConfigAccess::Allow => perform(true, cx),
        ConfigAccess::Deny => perform(false, cx),
        ConfigAccess::Ask => request(ClipboardAccess::Write, shared, cx, Box::new(perform)),
    }
}

/// Recovery replay (id zero) carries no request to complete.
fn complete_write(shared: &Shared, id: u64, status: ClipboardWriteResult) {
    complete_write_remembering(shared, id, status, false);
}

fn complete_write_remembering(shared: &Shared, id: u64, status: ClipboardWriteResult, remember: bool) {
    if id != 0
        && let Some(pane) = shared.pane()
    {
        pane.answer_clipboard_write(id, WriteCompletion { status, remember });
    }
}

/// What a Kitty read found: the requested representations and, when asked, the listing.
struct Snapshot {
    contents: Vec<ClipboardContent>,
    available: Vec<String>,
}

impl Snapshot {
    fn answer(self, remember: bool) -> ClipboardAnswer {
        ClipboardAnswer::Data {
            contents: self.contents,
            available: self.available,
            remember,
        }
    }
}

/// The answer a failed native access gives the program (ENOSYS, EIO).
fn failure_answer(failure: &MimeFailure) -> ClipboardAnswer {
    match failure {
        MimeFailure::Unsupported => ClipboardAnswer::Unsupported,
        MimeFailure::Io(reason) => {
            tracing::warn!(target: "ngterm::surface", %reason, "clipboard read failed");
            ClipboardAnswer::IoError
        }
    }
}

/// Reads what a Kitty read asks for from `location`.
fn gather(location: ClipboardLocation, mimes: &[String], list: bool, cx: &App) -> Result<Snapshot, ClipboardAnswer> {
    let contents = if mimes.is_empty() {
        Vec::new()
    } else {
        selection_clipboard::read_mimes(location, mimes, cx).map_err(|failure| failure_answer(&failure))?
    };
    let available = if list {
        selection_clipboard::mime_types(location, cx).map_err(|failure| failure_answer(&failure))?
    } else {
        Vec::new()
    };
    Ok(Snapshot { contents, available })
}

fn kitty_read(shared: &Rc<Shared>, read: &ClipboardReadRequest, cx: &mut App) {
    let (id, location) = (read.id, read.location);
    let reply = move |shared: &Shared, answer: ClipboardAnswer| {
        if let Some(pane) = shared.pane() {
            pane.answer_clipboard_read(id, answer);
        }
    };
    // deny refuses every Kitty read, a listing too (Ghostty's `kittyClipboardRead` checks it first): the listing is
    // exempt only from the prompt
    let policy = shared.config().clipboard.read;
    if policy == ConfigAccess::Deny {
        reply(shared, ClipboardAnswer::Denied);
        return;
    }
    if read.scope == ReadScope::ListOnly {
        let answer = gather(location, &[], true, cx).map_or_else(|answer| answer, |snapshot| snapshot.answer(false));
        reply(shared, answer);
        return;
    }
    let snapshot = match gather(location, &read.mimes, read.list, cx) {
        Ok(snapshot) => snapshot,
        Err(answer) => {
            reply(shared, answer);
            return;
        }
    };
    let nothing_to_disclose = read.mimes.is_empty() || (snapshot.contents.is_empty() && !read.list);
    if policy == ConfigAccess::Allow || read.granted || nothing_to_disclose {
        reply(shared, snapshot.answer(false));
        return;
    }
    let preview = clipboard_preview::view(&snapshot.contents, ClipboardAccess::Read, cx);
    let (mimes, list) = (read.mimes.clone(), read.list);
    let requester = Rc::clone(shared);
    let decided: KittyWaiter = Box::new(move |allowed, remember, cx| {
        let answer = if !allowed {
            ClipboardAnswer::Denied
        } else if REREAD_AFTER_ALLOW {
            gather(location, &mimes, list, cx).map_or_else(|answer| answer, |snapshot| snapshot.answer(remember))
        } else {
            snapshot.answer(remember)
        };
        reply(&requester, answer);
    });
    let (terminal, can_remember) = (shared.key(), read.can_remember);
    open_in_own_task(cx, move |cx| {
        present_kitty(ClipboardAccess::Read, terminal, can_remember, preview, decided, cx);
    });
}

fn kitty_write(shared: &Rc<Shared>, write: &ClipboardWrite, cx: &mut App) {
    let policy = shared.config().clipboard.write;
    let (id, location) = (write.id, write.location);
    if policy == ConfigAccess::Deny {
        complete_write(shared, id, ClipboardWriteResult::Denied);
        return;
    }
    let contents = write.contents.clone();
    let requester = Rc::clone(shared);
    let perform = move |allowed: bool, remember: bool, cx: &mut App| {
        if !allowed {
            complete_write(&requester, id, ClipboardWriteResult::Denied);
            return;
        }
        let status = match selection_clipboard::write_mimes(location, contents, cx) {
            Ok(()) => ClipboardWriteResult::Success,
            Err(MimeFailure::Unsupported) => ClipboardWriteResult::Unsupported,
            Err(MimeFailure::Io(reason)) => {
                tracing::warn!(target: "ngterm::surface", %reason, "clipboard write failed");
                ClipboardWriteResult::IoError
            }
        };
        complete_write_remembering(
            &requester,
            id,
            status,
            remember && status == ClipboardWriteResult::Success,
        );
    };
    if policy == ConfigAccess::Allow || write.granted {
        perform(true, false, cx);
        return;
    }
    let preview = clipboard_preview::view(&write.contents, ClipboardAccess::Write, cx);
    let (terminal, can_remember) = (shared.key(), write.can_remember);
    open_in_own_task(cx, move |cx| {
        let decided = Box::new(perform);
        present_kitty(ClipboardAccess::Write, terminal, can_remember, preview, decided, cx);
    });
}

/// Runs once with whether the user allowed a Kitty request and whether they asked to remember it.
type KittyWaiter = Box<dyn FnOnce(bool, bool, &mut App)>;

/// Asks about one Kitty request over the requesting terminal's window, with `preview`; a terminal with no window to ask
/// in is refused. Each request gets its own prompt (its own data); the window's alerts queue.
fn present_kitty(
    access: ClipboardAccess,
    terminal: u64,
    can_remember: bool,
    preview: Entity<clipboard_preview::Preview>,
    decided: KittyWaiter,
    cx: &mut App,
) {
    let spec = kitty_alert(access, can_remember);
    let allow = spec.buttons.iter().position(|button| button.label.as_ref() == ALLOW);
    let mut decided = Some(decided);
    let shown = super::keyboard::window_of(terminal).and_then(|handle| {
        handle
            .update(cx, |_, window, cx| {
                let Some(decided) = decided.take() else {
                    return;
                };
                crate::modal::open_alert_with(
                    window,
                    spec,
                    Some(preview.into()),
                    move |reply, _, cx| {
                        let allowed = Some(reply.button) == allow;
                        decided(allowed, allowed && can_remember && reply.checked, cx);
                    },
                    cx,
                );
            })
            .ok()
    });
    if shown.is_none()
        && let Some(decided) = decided.take()
    {
        tracing::info!(target: "ngterm::surface", terminal, "no window to ask in: clipboard access refused");
        decided(false, false, cx);
    }
}

/// Opens a prompt in a task of its own: a copy by the user handles the requests before it while the window is in use.
/// On Linux, the input that waits goes before the task. On Windows, the prompt can open first and take that input.
fn open_in_own_task(cx: &App, open: impl FnOnce(&mut App) + 'static) {
    cx.spawn(async move |cx| cx.update(open)).detach();
}

/// Resolves a program's clipboard access: at once with a remembered session choice, else after the prompt.
fn request(access: ClipboardAccess, shared: &Shared, cx: &mut App, waiter: Waiter) {
    let key = PromptKey {
        access,
        terminal: shared.key(),
    };
    let admission = cx.default_global::<ClipboardPrompts>().admit(key, waiter);
    match admission {
        Admission::Decided(waiter, allowed) => waiter(allowed, cx),
        Admission::Prompt(id) => open_in_own_task(cx, move |cx| present(key, id, cx)),
        Admission::Queued => {}
    }
}

fn answer(key: PromptKey, id: u64, allowed: bool, remember: bool, cx: &mut App) {
    let waiters = cx
        .default_global::<ClipboardPrompts>()
        .answer(key, id, allowed, remember);
    for waiter in waiters {
        waiter(allowed, cx);
    }
}

/// Shows the prompt over the requesting terminal's window; none to show it in refuses.
fn present(key: PromptKey, id: u64, cx: &mut App) {
    let spec = prompt_alert(key.access);
    let allow = spec.buttons.iter().position(|button| button.label.as_ref() == ALLOW);
    let shown = super::keyboard::window_of(key.terminal).and_then(|handle| {
        handle
            .update(cx, |_, window, cx| {
                crate::modal::open_alert(
                    window,
                    spec,
                    move |reply, window, cx| {
                        // without a window, the user did not choose the answer
                        let remember = reply.checked && window.is_some();
                        answer(key, id, Some(reply.button) == allow, remember, cx);
                    },
                    cx,
                );
            })
            .ok()
    });
    if shown.is_none() {
        tracing::info!(target: "ngterm::surface", terminal = key.terminal, "no window to ask in: clipboard access refused");
        answer(key, id, false, false, cx);
    }
}

#[cfg(test)]
#[path = "clipboard_tests.rs"]
mod tests;
