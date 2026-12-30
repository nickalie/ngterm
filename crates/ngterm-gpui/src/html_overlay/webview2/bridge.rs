//! ngterm's ordinary control scripts in a `WebView2` page and what they post back. Its document-created-script API
//! has no named worlds or reply-capable message handlers (`WebKit`'s `messageHandlers`), so on a page that runs its
//! JavaScript the bridge runs in the page's own world from one closure that holds what the page must not reach (a page
//! with its JavaScript off: below):
//!
//! - separate random credentials for posts and replies. Page-world replies may be observable by page code on
//!   `WebView2`, so a reply never discloses the credential used for input reports. This is defence in depth in the
//!   page's JavaScript realm, not an isolated-world boundary. Native navigation and grants enforce access policy.
//! - on macOS, requests use `WebKit`'s reply-capable main-frame message handler; replies settle its native promise
//!   directly instead of passing through page-visible window events or wry's script queue.
//! - the bridge's handler (upstream's `messageHandlers.ngterm`), whose `postMessage` returns a promise the host's
//!   reply settles: the reply comes back as a web message (`PostWebMessageAsJson`) carrying a separate reply credential, so a reply
//!   the page forged (a `message` event it dispatched itself, which `WebView2`'s own does not tell apart by
//!   `isTrusted`) settles nothing. Core's adapter and `--js` relay run over it unchanged but for the name they reach it
//!   by.
//! - the user's input, real presses and keys only (`isTrusted`, which page code cannot fake), reported for
//!   auto-follow and to lift a declined hand-off's silence (upstream's `onUserInput`). On Windows a press also says
//!   which key it was and when, as no key event reports a typed character (`keys`): it ends a half-typed leader.
//! - on Windows, the keys of a live leader or repeat window (`keys`): the host tells the script which keys would
//!   advance or complete the sequence ([`live_keys`]) and until when, the capture listener stops those and only those
//!   and reports them; their autorepeats and releases stay consumed after the sequence ends. With no sequence live it
//!   stops no fresh press. The script's word can lag the host's: a stopped key
//!   the keymap no longer takes goes back into the page ([`redelivery`]) so it is never lost. That script runs in the
//!   top frame alone, so a tail typed inside an iframe goes on reaching the frame.
//! - on Windows, on a page with its JavaScript on, a `window.close()` called before the load ends waits for that end,
//!   but no longer than a short limit (`close_after_load`).
//!
//! With the page's JavaScript off (`IsScriptEnabled`), `WebView2` runs no document-created script in the page's world
//! either, so these scripts run in CDP's named world [`INPUT_WORLD`] (`native`) and nothing of the page's runs: they
//! post through CDP's binding [`INPUT_BINDING`] and hear the host through [`INPUT_RECEIVE`] there, not as web
//! messages. The page cannot reach that world.
//! The guard script ([`GUARD_SCRIPT`]), in each frame it runs in, keeps a page from what the WPE host refuses
//! natively: file choosers and the File System Access pickers, and files pasted onto a page (dropped ones are refused
//! natively, `native.rs`). `WebView2` offers no native refusal of a file chooser: no event before one opens (webview2-com
//! 0.39.1's API has `SaveAsUIShowing`, the page's own Save As, and `PermissionRequested`'s `FILE_READ_WRITE`, which
//! comes after a File System Access picker, not before), and no setting that turns them off. On a page that runs its
//! JavaScript, the guard runs in the page world to replace the APIs authored code calls. On a page with its JavaScript
//! off, no authored code calls them, and its listeners in [`INPUT_WORLD`] see the same events, but only in the frames
//! of the top document's process: CDP adds a new-document script on the web view's own target alone, and an
//! out-of-process (cross-site) iframe is a target of its own, which gets no guard. Markdown and text pages
//! also use the separate CDP named-world renderer (`native::add_world_script`), with no bridge.
//! The guard is defence in depth, not a boundary: it takes what it calls before any page
//! script runs, but a page can still open a chooser through a realm it did not run in (a same-origin frame
//! `WebView2` injects no script into, such as a fresh `about:blank` one, whose own `HTMLElement.prototype.click`
//! clicks a detached file input), and a user's click on a file input inside a closed shadow root escapes it when the
//! root was declared in markup (`<template shadowrootmode="closed">`), or when a page's listener stops the click
//! before it reaches the root. The user still has to pick a file in the dialog. A script written by a late
//! `document.write()` runs before the window's listeners are back, so a capture listener it puts on the window hears a
//! paste first; and `WebKit` runs these scripts again in the document `document.open()` starts, after the page's own.
//! Text with an image beside it goes into the field by the engine's own insertion, so on Windows a rich-text field
//! (`contenteditable`) still shows the page that image, never a path: `beforeinput` carries it, and with no HTML on the
//! clipboard the engine inserts it as an `<img>` instead of the text.

use std::fmt::Write as _;

use ngterm_core::html::bridge::{self, RELAY_SCRIPT, files_event, files_wait_script};
use ngterm_proto::RemotePeer;
use serde_json::Value;

/// How core's scripts reach the bridge's handler on `WebKit`; here the closure's own name for it.
const WEBKIT_HANDLER: &str = "window.webkit.messageHandlers.ngterm";
const HANDLER: &str = "ngtermHandler";

/// The named world ngterm's scripts run in on a `WebView2` page with its JavaScript off (module docs).
#[cfg(not(target_os = "macos"))]
pub const INPUT_WORLD: &str = "ngterm-input";
/// The binding the scripts in [`INPUT_WORLD`] post through; its first, empty post names the world's context.
#[cfg(not(target_os = "macos"))]
pub const INPUT_BINDING: &str = "ngtermInputBinding";
/// The function in [`INPUT_WORLD`] that hands the host's message to the scripts' `message` listeners.
#[cfg(not(target_os = "macos"))]
pub const INPUT_RECEIVE: &str = "ngtermInputReceive";
/// The named world the theme runs in on a `WebView2` page (upstream's `themeWorld`).
#[cfg(not(target_os = "macos"))]
pub const THEME_WORLD: &str = "ngterm-theme";

/// The script that reports the user's input and, on a themed page, carries the bridge (module docs), for the top
/// frame only, and an accepting page's wait for files (`files`), whose script holds the guard for every frame, as the
/// guard reports the pastes; `nonce` holds the page's independent post and reply credentials, and `app` is the app whose
/// names the page knows ([`ngterm_core::html::HtmlOverlay::app`]).
#[must_use]
pub fn page_script(nonce: &str, app: RemotePeer, themed: bool, javascript: bool, accepts_files: bool) -> String {
    let (request_nonce, response_nonce) = credentials(nonce);
    let mut script = format!(
        r#"(() => {{
  {transport}
  const stringify = JSON.stringify;
  {typed}
  const nonce = '{request_nonce}';
  const responseNonce = '{response_nonce}';
  const send = (kind, rest) => post('{{"n":"' + nonce + '","k":"' + kind + '"' + rest + '}}', kind);
  const report = (click) => (event) => {{ if (event.isTrusted) send('input', ',"click":' + click + (click ? '' : typed(event))); }};
  {keydown}
  window.addEventListener('pointerdown', report(true), true);
  window.addEventListener('keydown', keydown, true);
"#,
        transport = transport(javascript),
        typed = typed(),
        keydown = keydown(),
    );
    if javascript {
        script.push_str(&close_after_load());
    }
    if themed {
        push_bridge(&mut script, app, javascript);
    }
    let accepts_files = accepts_files && themed && javascript;
    if accepts_files {
        push_files(&mut script, app);
    }
    script.push_str("})();");
    if accepts_files {
        script = format!("{{ const acceptPastes = {GUARD_SCRIPT}{script} }}");
    }
    script
}

/// An accepting page's wait for files, over the bridge's requests, and what the guard does with a paste that can carry
/// files: it reports the paste, and the host reads the clipboard itself. `WebKit` enables the menu's Paste outside a
/// text field only for a page that cancels `beforepaste`.
fn push_files(script: &mut String, app: RemotePeer) {
    script.push_str(&files_wait_script("() => ask('files', '')", &files_event(app)));
    let menu = cfg!(target_os = "macos");
    let _ = writeln!(script, "\n  acceptPastes(() => send('paste', ''), {menu});");
}

/// The bridge's handler on a themed page: core's relay on a scripted one, then its adapter. A request's number starts at
/// random, so an answer to one of the document before never settles one of this document.
fn push_bridge(script: &mut String, app: RemotePeer, javascript: bool) {
    let _ = write!(
        script,
        r#"  const waiting = new Map();
  let next = Math.floor(Math.random() * 2 ** 40);
  const ask = (kind, rest) => new Promise((resolve, reject) => {{
    const id = ++next;
    waiting.set(id, {{resolve, reject}});
    send(kind, ',"id":' + id + rest);
  }});
  listen('message', (event) => {{
    const data = event.data;
    if (!data || data.ngterm !== 'reply' || data.n !== responseNonce || !waiting.has(data.id)) return;
    const {{resolve, reject}} = waiting.get(data.id);
    waiting.delete(data.id);
    if (typeof data.error === 'string') reject(new Error(data.error)); else resolve(data.result);
  }});
  const {HANDLER} = Object.freeze({{postMessage: async (body) => {{
    const text = stringify(body);
    if (typeof text !== 'string') throw new Error('invalid request');
    return ask('bridge', ',"body":' + text);
  }}}});
"#
    );
    if javascript {
        script.push_str(&RELAY_SCRIPT.replace(WEBKIT_HANDLER, HANDLER));
        script.push('\n');
    }
    script.push_str(&bridge::adapter_script(app).replace(WEBKIT_HANDLER, HANDLER));
    script.push('\n');
}

/// On Windows, a `window.close()` the page calls before its load ends waits for that end, for at most
/// [`CLOSE_HOLD_MS`]. `WebView2` aborts the load of a document that closes itself (`CONNECTION_ABORTED`, before
/// `WindowCloseRequested`), where `WebKit` finishes it and then asks for the close (upstream's `webViewDidClose`): a page
/// session's own close held by a pending pick then showed a failed page. A load that a stalled subresource holds open
/// does not hold the close past the limit. The real `close()` still runs, so Chromium's rule on which windows may close
/// holds.
fn close_after_load() -> String {
    #[cfg(not(target_os = "macos"))]
    {
        format!(
            r"  const closeNow = Function.call.bind(window.close);
  const later = setTimeout;
  let loaded = false;
  let held = false;
  const release = () => {{ if (held) {{ held = false; closeNow(window); }} }};
  window.addEventListener('load', () => later(() => {{ loaded = true; release(); }}), true);
  try {{
    Object.defineProperty(window, 'close', {{value: {{close() {{
      if (loaded) closeNow(window); else if (!held) {{ held = true; later(release, {CLOSE_HOLD_MS}); }}
    }}}}.close, writable: true, enumerable: true, configurable: true}});
  }} catch (error) {{}}
"
        )
    }
    #[cfg(target_os = "macos")]
    {
        String::new()
    }
}

/// The longest wait of a held `window.close()` for its page's load ([`close_after_load`]).
#[cfg(not(target_os = "macos"))]
pub(super) const CLOSE_HOLD_MS: u32 = 2000;

/// Host-specific transports are selected explicitly, so edits to the Windows setup cannot disable macOS.
/// On Windows a page with its JavaScript off runs the scripts in [`INPUT_WORLD`], over its binding (module docs).
fn transport(javascript: bool) -> String {
    #[cfg(not(target_os = "macos"))]
    {
        if javascript {
            r"if (window.top !== window || !window.chrome || !window.chrome.webview) return;
  const webview = window.chrome.webview;
  const nativePost = webview.postMessage.bind(webview);
  const post = (body, kind) => nativePost(body);
  const listen = webview.addEventListener.bind(webview);"
                .to_owned()
        } else {
            isolated_transport()
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = javascript;
        r"if (window.top !== window || !window.ipc || !window.webkit.messageHandlers.ngtermBridge) return;
  const inputPost = window.ipc.postMessage.bind(window.ipc);
  const handler = window.webkit.messageHandlers.ngtermBridge;
  const bridgePost = handler.postMessage.bind(handler);
  const then = Function.call.bind(Promise.prototype.then);
  const parse = JSON.parse;
  let receive = () => {};
  const listen = (kind, callback) => { receive = callback; };
  const post = (body, kind) => {
    if (kind !== 'bridge' && kind !== 'files') { inputPost(body); return; }
    const id = parse(body).id;
    then(bridgePost(body), data => receive({data}), error => receive({data: {
      ngterm: 'reply', n: responseNonce, id, error: String(error)
    }}));
  };"
        .to_owned()
    }
}

/// The transport in [`INPUT_WORLD`]: posts go through [`INPUT_BINDING`], and [`INPUT_RECEIVE`] hands the host's
/// messages to the listeners as `WebView2`'s web messages would. The empty post names the world's context, again when
/// the back/forward cache restores the document, as no new-document script runs then.
#[cfg(not(target_os = "macos"))]
fn isolated_transport() -> String {
    format!(
        r"if (window.top !== window || typeof {INPUT_BINDING} !== 'function') return;
  const nativePost = {INPUT_BINDING};
  const post = (body, kind) => nativePost(body);
  const listeners = [];
  const listen = (kind, callback) => {{ listeners.push(callback); }};
  globalThis.{INPUT_RECEIVE} = (data) => {{ for (const callback of listeners) callback({{data}}); }};
  nativePost('');
  window.addEventListener('pageshow', (event) => {{ if (event.persisted) nativePost(''); }}, true);"
    )
}

/// What a keydown's report adds on Windows: the key and when it went down, in the system clock's milliseconds since the
/// epoch, for a fresh press with no Control or Alt held. `AcceleratorKeyPressed` reports the keys that have those
/// (`keys`), and upstream's monitor leaves an autorepeat alone. It reads the event through getters taken before the
/// page's scripts ran ([`keydown`]). macOS's monitor hears every press itself.
fn typed() -> &'static str {
    #[cfg(not(target_os = "macos"))]
    {
        r#"const {floor} = Math;
  const {now} = Date;
  const sinceOrigin = performance.now.bind(performance);
  const stampOf = Function.call.bind(Object.getOwnPropertyDescriptor(Event.prototype, 'timeStamp').get);
  const keyField = (name) => Function.call.bind(Object.getOwnPropertyDescriptor(KeyboardEvent.prototype, name).get);
  const [virtualKey, repeated, keyName, codeName, shifted, ctrl, alt, meta, composing] =
    ['keyCode', 'repeat', 'key', 'code', 'shiftKey', 'ctrlKey', 'altKey', 'metaKey', 'isComposing'].map(keyField);
  const pressedAt = (event) => floor(now() - (sinceOrigin() - stampOf(event)));
  const typed = (event) => repeated(event) || ctrl(event) || alt(event) ? '' :
    ',"key":' + stringify(keyName(event) || '') + ',"code":' + stringify(codeName(event) || '') + ',"at":' + pressedAt(event);"#
    }
    #[cfg(target_os = "macos")]
    {
        "const typed = () => '';"
    }
}

/// The keydown listener. On Windows it stops the keys a live sequence takes ([`live_keys`]) and reports them instead of
/// the page getting them, and a stopped key's autorepeats, reported too, until its release, which it swallows without a
/// report; everything else is the page's and is reported as `input`. A key that an input method or a dead key is
/// composing stays the page's too. What it reads of the event ([`typed`]'s getters) it took before the page's scripts
/// ran, as the guard does: an event's `isTrusted` cannot be faked, but its other fields can be replaced on the
/// prototype. macOS's monitor takes these keys itself.
fn keydown() -> &'static str {
    #[cfg(not(target_os = "macos"))]
    {
        r#"const prevent = Function.call.bind(Event.prototype.preventDefault);
  const halt = Function.call.bind(Event.prototype.stopImmediatePropagation);
  const stopped = new Set();
  let live = null;
  let until = 0;
  let after = 0;
  listen('message', (event) => {
    const data = event.data;
    if (!data || data.ngterm !== 'keys' || data.n !== responseNonce) return;
    live = data.keys.length ? new Set(data.keys) : null;
    until = sinceOrigin() + data.ms;
    after = data.after || 0;
  });
  const stops = (event) => {
    const key = virtualKey(event);
    if (repeated(event)) return stopped.has(key);
    stopped.delete(key);
    if (pressedAt(event) < after) return false;
    if (!live || ctrl(event) || alt(event) || meta(event) || composing(event) || keyName(event) === 'Dead') return false;
    if (sinceOrigin() >= until) { live = null; return false; }
    return live.has(key | (shifted(event) ? 0x100 : 0));
  };
  const reportInput = report(false);
  const keydown = (event) => {
    if (!event.isTrusted || !stops(event)) { reportInput(event); return; }
    prevent(event);
    halt(event);
    stopped.add(virtualKey(event));
    send('key', ',"vk":' + virtualKey(event) + ',"shift":' + shifted(event) + ',"repeat":' + repeated(event) +
      ',"key":' + stringify(keyName(event)) + ',"code":' + stringify(codeName(event)) + ',"at":' + pressedAt(event));
  };
  window.addEventListener('keyup', (event) => {
    if (event.isTrusted && stopped.delete(virtualKey(event))) { prevent(event); halt(event); }
  }, true);"#
    }
    #[cfg(target_os = "macos")]
    {
        "const keydown = report(false);"
    }
}

fn credentials(nonce: &str) -> (&str, &str) {
    nonce.split_once(':').unwrap_or((nonce, nonce))
}

/// A `--js` file page's `request` under the name of `app` (core's helper), in the top frame.
#[must_use]
pub fn helper_script(app: RemotePeer) -> String {
    format!("if (window.top === window) {}", bridge::helper_script(app))
}

/// The guard every frame of every page runs (module docs). It takes every function it calls before the page's
/// scripts run, each bound to `call` so that no later property read reaches the page's replacements: a page replacing
/// `Event.prototype.preventDefault`, `composedPath`, `Array.prototype.some`, an input's `type` or
/// `HTMLInputElement[Symbol.hasInstance]` afterwards changes nothing. An input is a file input by its own `type`
/// getter, whose brand check refuses anything but an input element. A detached input's click never reaches the
/// window's listener, so `click()` and `dispatchEvent` of a `click` (Chromium runs a file input's activation for a
/// page's synthetic click, and for no other untrusted event) on a file input are refused, and so is its
/// `showPicker()`; a click inside a closed shadow root is hidden from the window's `composedPath`, so a root made by
/// `attachShadow` gets the window's listener too. The page only ever sees the guarded methods, and replacing them gives
/// it no way back to the originals in this realm. `document.open()` removes the window's listeners, so it, `write` and
/// `writeln` put them back.
///
/// One listener decides on every paste: one with files ends before the page hears it, and only text with an image
/// beside it, as of a spreadsheet's cells, still goes into the field. The script's value is a function that makes the
/// listener report each paste it ends to an accepting page's host ([`page_script`]), which also ends a paste that shows
/// nothing, as a plain-text paste of files does. Its limits: the module docs.
pub const GUARD_SCRIPT: &str = include_str!("guard.js");

/// What ngterm's script in a page posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// The user pressed (`click`) or typed in the page; `typed_at` is when, for a key that can end a half-typed leader
    /// (`typed`), in milliseconds since the epoch. `typed_code` names that press's physical key, for release ownership.
    Input {
        click: bool,
        typed_at: Option<u64>,
        typed_code: Option<String>,
    },
    /// A bridge request: its reply id and the JSON the page sent.
    Bridge { id: u64, body: String },
    /// An accepting page waits for its next files with request `id`.
    Files { id: u64 },
    /// The user pasted into an accepting page what can be files or an image: the host's clipboard says.
    Paste,
    /// A key the script stopped for a live sequence ([`keydown`]): the keymap's now, or given back to the page.
    #[cfg(not(target_os = "macos"))]
    Key(StoppedKey),
}

/// A key the page's script kept from the page, as it reported it.
#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedKey {
    pub virtual_key: u32,
    pub shift: bool,
    pub repeat: bool,
    /// The event's `key` and `code`, which giving it back to the page needs ([`redelivery`]).
    pub key: String,
    pub code: String,
    /// When it went down, in milliseconds since the epoch.
    pub at: u64,
}

/// What [`live_keys`] adds to a virtual key for a press with Shift held; the script's `0x100`.
#[cfg(not(target_os = "macos"))]
pub const SHIFTED: u32 = 0x100;

/// The message `raw` carries when ngterm's script posted it with `nonce`; `None` for anything else (the page's own
/// messages, a frame's, a malformed one).
#[must_use]
pub fn parse(raw: &str, nonce: &str) -> Option<Message> {
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.get("n")?.as_str()? != credentials(nonce).0 {
        return None;
    }
    match value.get("k")?.as_str()? {
        "input" => Some(Message::Input {
            click: value.get("click")?.as_bool()?,
            typed_at: typed_at(&value),
            typed_code: value.get("code").and_then(Value::as_str).map(str::to_owned),
        }),
        "bridge" => Some(Message::Bridge {
            id: value.get("id")?.as_u64()?,
            body: value.get("body")?.to_string(),
        }),
        "files" => Some(Message::Files {
            id: value.get("id")?.as_u64()?,
        }),
        "paste" => Some(Message::Paste),
        #[cfg(not(target_os = "macos"))]
        "key" => Some(Message::Key(stopped_key(&value)?)),
        _ => None,
    }
}

/// The stopped key the report `value` names.
#[cfg(not(target_os = "macos"))]
fn stopped_key(value: &Value) -> Option<StoppedKey> {
    Some(StoppedKey {
        virtual_key: u32::try_from(value.get("vk")?.as_u64()?).ok()?,
        shift: value.get("shift")?.as_bool()?,
        repeat: value.get("repeat")?.as_bool()?,
        key: value.get("key")?.as_str()?.to_owned(),
        code: value.get("code")?.as_str()?.to_owned(),
        at: value.get("at")?.as_u64()?,
    })
}

/// When the report `value` says a key that can end a half-typed leader went down: a bare modifier is the next chord
/// being typed, and a key no name is known for names no chord either.
fn typed_at(value: &Value) -> Option<u64> {
    let key = value.get("key")?.as_str()?;
    let names_no_key = matches!(
        key,
        "" | "Unidentified"
            | "Alt"
            | "AltGraph"
            | "CapsLock"
            | "Control"
            | "Fn"
            | "FnLock"
            | "Hyper"
            | "Meta"
            | "NumLock"
            | "OS"
            | "ScrollLock"
            | "Shift"
            | "Super"
            | "Symbol"
            | "SymbolLock"
    );
    if names_no_key { None } else { value.get("at")?.as_u64() }
}

/// The web message that settles bridge request `id` of the page signing with `nonce` with `answer`: its result, or
/// its rejection's text.
#[must_use]
pub fn reply(id: u64, nonce: &str, answer: Result<Value, String>) -> String {
    let nonce = credentials(nonce).1;
    let message = match answer {
        Ok(result) => serde_json::json!({"ngterm": "reply", "n": nonce, "id": id, "result": result}),
        Err(error) => serde_json::json!({"ngterm": "reply", "n": nonce, "id": id, "error": error}),
    };
    message.to_string()
}

/// The web message that tells the script of the page signing with `nonce` which `keys` a live sequence takes for the
/// next `ms` milliseconds: virtual keys, each with [`SHIFTED`] when it is the press with Shift; none when no sequence is
/// live. `after` is the sequence's last fresh press time: an older key given back to the page must not be stopped
/// again, even if the new sequence binds the same key.
#[cfg(not(target_os = "macos"))]
#[must_use]
pub fn live_keys(nonce: &str, keys: &[u32], ms: u64, after: Option<u64>) -> String {
    serde_json::json!({"ngterm": "keys", "n": credentials(nonce).1, "keys": keys, "ms": ms, "after": after}).to_string()
}

/// The `Input.dispatchKeyEvent` calls that give `key` back to the page: a trusted press and release, so a text field
/// types it and a page's own listeners see it. A stopped key's real press has already gone, so this one is never an
/// autorepeat. It keeps the original press time so its input report cannot end a newer leader.
#[cfg(not(target_os = "macos"))]
#[must_use]
pub fn redelivery(key: &StoppedKey) -> [Value; 2] {
    let text = match key.key.as_str() {
        "Enter" => Some("\r".to_owned()),
        name if name.chars().count() == 1 => Some(name.to_owned()),
        _ => None,
    };
    let event = |kind: &str| {
        serde_json::json!({
            "type": kind,
            "key": key.key,
            "code": key.code,
            "windowsVirtualKeyCode": key.virtual_key,
            "timestamp": std::time::Duration::from_millis(key.at).as_secs_f64(),
            "modifiers": if key.shift { 8 } else { 0 },
        })
    };
    let mut press = event(if text.is_some() { "keyDown" } else { "rawKeyDown" });
    if let Some(text) = text {
        press["text"] = Value::String(text);
    }
    [press, event("keyUp")]
}

/// Core's theme script as a `WebView2` document runs it: at document creation the document has no root element yet
/// (`WebKit` runs its start scripts once it has one), so the style goes in once the root is there, before anything
/// the document holds.
#[must_use]
pub fn theme_script(script: &str) -> String {
    format!(
        "(() => {{\n  const apply = () => {{ {script} }};\n  if (document.documentElement) {{ apply(); return; }}\n  \
         new MutationObserver((records, observer) => {{\n    if (!document.documentElement) return;\n    \
         observer.disconnect();\n    apply();\n  }}).observe(document, {{childList: true}});\n}})();"
    )
}

/// Independent random 128-bit credentials for a page's posts and replies.
#[must_use]
pub fn nonce() -> String {
    format!("{}:{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_counts_only_with_the_page_nonce() {
        let credential = nonce();
        let nonce = credentials(&credential).0;
        let bridge =
            format!(r#"{{"n":"{nonce}","k":"bridge","id":3,"body":{{"cmd":"notify","args":{{"text":"hi"}}}}}}"#);
        let Some(Message::Bridge { id, body }) = parse(&bridge, &credential) else {
            panic!("a bridge request");
        };
        assert_eq!(id, 3);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            serde_json::json!({"cmd": "notify", "args": {"text": "hi"}})
        );
        let input = format!(r#"{{"n":"{nonce}","k":"input","click":true}}"#);
        assert_eq!(
            parse(&input, &credential),
            Some(Message::Input {
                click: true,
                typed_at: None,
                typed_code: None
            })
        );
        assert_eq!(parse(&input, "other"), None, "another page's or a forged nonce");
        assert_eq!(parse(r#"{"k":"input","click":true}"#, nonce), None, "no nonce");
        assert_eq!(parse("not json", nonce), None);
        assert_eq!(parse(&format!(r#"{{"n":"{nonce}","k":"other"}}"#), nonce), None);
    }

    #[test]
    fn a_keydown_report_says_when_a_key_that_can_end_a_leader_went_down() {
        let credential = nonce();
        let nonce = credentials(&credential).0;
        let typed = |rest: &str| {
            let raw = format!(r#"{{"n":"{nonce}","k":"input","click":false{rest}}}"#);
            let Some(Message::Input {
                click: false, typed_at, ..
            }) = parse(&raw, &credential)
            else {
                panic!("an input report: {rest}");
            };
            typed_at
        };
        for key in ["g", "G", " ", "ю", "Enter", "ArrowLeft", "Dead", "Process"] {
            assert_eq!(typed(&format!(r#","key":"{key}","at":7"#)), Some(7), "{key}");
        }
        for key in [
            "",
            "Unidentified",
            "Alt",
            "AltGraph",
            "CapsLock",
            "Control",
            "Fn",
            "FnLock",
            "Hyper",
            "Meta",
            "NumLock",
            "OS",
            "ScrollLock",
            "Shift",
            "Super",
            "Symbol",
            "SymbolLock",
        ] {
            assert_eq!(typed(&format!(r#","key":"{key}","at":7"#)), None, "{key}");
        }
        assert_eq!(typed(""), None, "a chord's report names no key");
        assert_eq!(typed(r#","key":"g""#), None, "no time");
        assert_eq!(typed(r#","key":"g","at":"soon""#), None);
        assert_eq!(typed(r#","key":7,"at":7"#), None);
    }

    #[test]
    fn a_typed_report_carries_the_physical_key_independently_of_its_text() {
        let raw = r#"{"n":"nonce","k":"input","click":false,"key":"ю","code":"KeyG","at":7}"#;
        assert_eq!(
            parse(raw, "nonce"),
            Some(Message::Input {
                click: false,
                typed_at: Some(7),
                typed_code: Some("KeyG".into()),
            })
        );
    }

    /// The script a page runs on Windows reports the key of a fresh press without Control or Alt, as JSON the host
    /// parses whatever the key is called; macOS's monitor hears every press itself, so its reports stay as they were.
    #[test]
    fn only_windows_pages_say_which_key_they_typed() {
        let script = page_script(&nonce(), RemotePeer::Ngterm, false, false, false);
        let says = script.contains(r#","key":' + stringify(keyName(event)"#);
        assert_eq!(says, !cfg!(target_os = "macos"));
        assert_eq!(
            script.contains("repeated(event) || ctrl(event) || alt(event)"),
            !cfg!(target_os = "macos")
        );
        assert_eq!(script.contains("const typed = () => '';"), cfg!(target_os = "macos"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_stopped_keys_report_names_the_key_and_how_it_was_pressed() {
        let credential = nonce();
        let nonce = credentials(&credential).0;
        let report = format!(
            r#"{{"n":"{nonce}","k":"key","vk":71,"shift":true,"repeat":false,"key":"G","code":"KeyG","at":9}}"#
        );
        assert_eq!(
            parse(&report, &credential),
            Some(Message::Key(StoppedKey {
                virtual_key: 71,
                shift: true,
                repeat: false,
                key: "G".to_owned(),
                code: "KeyG".to_owned(),
                at: 9
            }))
        );
        let forged = format!(r#"{{"n":"{}","k":"key","vk":71}}"#, credentials(&credential).1);
        assert_eq!(
            parse(&forged, &credential),
            None,
            "the reply credential authorizes nothing"
        );
        assert_eq!(
            parse(&format!(r#"{{"n":"{nonce}","k":"key","vk":71}}"#), &credential),
            None
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_host_tells_the_script_the_live_keys_with_the_reply_credential() {
        let credential = nonce();
        let told: Value =
            serde_json::from_str(&live_keys(&credential, &[0x47, 0x47 | SHIFTED], 1500, Some(9))).unwrap();
        assert_eq!(
            told,
            serde_json::json!({"ngterm": "keys", "n": credentials(&credential).1, "keys": [71, 327], "ms": 1500, "after": 9})
        );
        let idle: Value = serde_json::from_str(&live_keys(&credential, &[], 0, None)).unwrap();
        assert_eq!(idle["keys"], serde_json::json!([]));
    }

    /// The script is what stops a key, in a real page's capture phase: the part a unit test can see is what it reads.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_script_stops_live_keys_and_reports_them_as_trusted_only() {
        let script = page_script(&nonce(), RemotePeer::Ngterm, false, false, false);
        assert!(script.contains("data.ngterm !== 'keys' || data.n !== responseNonce"));
        assert!(script.contains("if (!event.isTrusted || !stops(event))"));
        assert!(script.contains("window.addEventListener('keydown', keydown, true)"));
    }

    /// `WebView2` runs no page-world script on a page with its JavaScript off: there the scripts talk over their
    /// world's binding, and elsewhere over the web message.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_page_without_javascript_reports_through_its_world() {
        for themed in [false, true] {
            let isolated = page_script(&nonce(), RemotePeer::Ngterm, themed, false, false);
            assert!(isolated.contains(&format!("const nativePost = {INPUT_BINDING};")));
            assert!(isolated.contains(&format!("globalThis.{INPUT_RECEIVE} = ")));
            assert!(
                isolated.contains("if (event.persisted) nativePost('')"),
                "a restored document names its context"
            );
            assert!(!isolated.contains("chrome.webview"));
            let scripted = page_script(&nonce(), RemotePeer::Ngterm, themed, true, false);
            assert!(scripted.contains("window.chrome.webview") && !scripted.contains(INPUT_BINDING));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_page_stops_no_key() {
        let script = page_script(&nonce(), RemotePeer::Ngterm, false, false, false);
        assert!(script.contains("const keydown = report(false);"));
        assert!(!script.contains("preventDefault") && !script.contains("stopImmediatePropagation"));
        let credential = nonce();
        let nonce = credentials(&credential).0;
        let report = format!(
            r#"{{"n":"{nonce}","k":"key","vk":71,"shift":false,"repeat":false,"key":"g","code":"KeyG","at":9}}"#
        );
        assert_eq!(parse(&report, &credential), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_stopped_key_goes_back_to_the_page_as_a_trusted_press_and_release() {
        let stopped = |key: &str, code: &str, virtual_key: u32, shift: bool| StoppedKey {
            virtual_key,
            shift,
            repeat: true,
            key: key.to_owned(),
            code: code.to_owned(),
            at: 0,
        };
        let [press, release] = redelivery(&stopped("G", "KeyG", 71, true));
        assert_eq!(
            press,
            serde_json::json!({
                "type": "keyDown", "key": "G", "code": "KeyG", "windowsVirtualKeyCode": 71, "modifiers": 8, "text": "G", "timestamp": 0.0
            })
        );
        assert_eq!(
            release,
            serde_json::json!({
                "type": "keyUp", "key": "G", "code": "KeyG", "windowsVirtualKeyCode": 71, "modifiers": 8, "timestamp": 0.0
            })
        );
        let [enter, _] = redelivery(&stopped("Enter", "Enter", 13, false));
        assert_eq!(enter["text"], "\r", "Enter types a line break");
        let [backspace, _] = redelivery(&stopped("Backspace", "Backspace", 8, false));
        assert_eq!(backspace["type"], "rawKeyDown", "Backspace types nothing");
        assert!(backspace.get("text").is_none());
    }

    /// Redelivery is the original press, even when the renderer reports it after a newer leader armed.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn redelivery_keeps_the_original_press_time() {
        let key = StoppedKey {
            virtual_key: 71,
            shift: false,
            repeat: false,
            key: "g".into(),
            code: "KeyG".into(),
            at: 1_794_184_123_456,
        };
        for event in redelivery(&key) {
            assert_eq!(event["timestamp"], serde_json::json!(1_794_184_123.456));
        }
    }

    #[test]
    fn a_reply_does_not_authorize_forged_input() {
        let nonce = nonce();
        let reply: Value = serde_json::from_str(&reply(1, &nonce, Ok(Value::Null))).unwrap();
        let forged = serde_json::json!({"n": reply["n"], "k": "input", "click": true});
        assert!(parse(&forged.to_string(), &nonce).is_none());
        assert_ne!(credentials(&nonce).0, credentials(&nonce).1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_uses_a_native_reply_transport() {
        let script = page_script(&nonce(), RemotePeer::Ngterm, true, true, false);
        assert!(script.contains("window.ipc") && script.contains("ngtermBridge"));
        assert!(!script.contains("window.chrome") && !script.contains("window.dispatchEvent"));
    }

    #[test]
    fn only_an_accepting_page_waits_for_files_and_reports_a_paste_of_them() {
        let accepting = page_script("n:r", RemotePeer::Ngterm, true, true, true);
        for part in ["ask('files', '')", "ngterm:files", "send('paste', '')"] {
            assert!(accepting.contains(part), "{part}");
            for (themed, javascript, accepts) in [(true, true, false), (false, true, true), (true, false, true)] {
                assert!(
                    !page_script("n:r", RemotePeer::Ngterm, themed, javascript, accepts).contains(part),
                    "{part}"
                );
            }
        }
        assert_eq!(
            accepting.contains("send('paste', ''), true)"),
            cfg!(target_os = "macos")
        );
        assert_eq!(
            parse(r#"{"n":"n","k":"files","id":9}"#, "n:r"),
            Some(Message::Files { id: 9 })
        );
        assert_eq!(parse(r#"{"n":"n","k":"paste"}"#, "n:r"), Some(Message::Paste));
        assert_eq!(parse(r#"{"n":"x","k":"paste"}"#, "n:r"), None, "the page's own post");
    }

    #[test]
    fn a_page_of_an_agterm_origin_finds_agterms_names_and_no_page_finds_both() {
        for (app, other) in [(RemotePeer::Ngterm, "agterm"), (RemotePeer::Agterm, "ngterm")] {
            let own = app.name();
            let page = page_script("n:r", app, true, true, true);
            assert!(page.contains(&format!("data-{own}")) && page.contains(&format!("{own}:files")));
            assert!(!page.contains(&format!("data-{other}")) && !page.contains(&format!("{other}:files")));
            assert!(page.contains(&format!("const handler = {HANDLER};")), "{own}");
            let helper = helper_script(app);
            assert!(helper.contains(&format!("(window, '{own}', ")), "{own}");
            assert!(!helper.contains(&format!("(window, '{other}', ")), "{own}");
        }
    }

    #[test]
    fn a_reply_settles_its_request() {
        let ok: Value = serde_json::from_str(&reply(7, "n1", Ok(serde_json::json!({"text": "done"})))).unwrap();
        assert_eq!(
            ok,
            serde_json::json!({"ngterm": "reply", "n": "n1", "id": 7, "result": {"text": "done"}})
        );
        let refused: Value = serde_json::from_str(&reply(8, "n1", Err("page closed".to_owned()))).unwrap();
        assert_eq!(
            refused,
            serde_json::json!({"ngterm": "reply", "n": "n1", "id": 8, "error": "page closed"})
        );
    }

    #[test]
    fn the_theme_waits_for_the_documents_root() {
        let theme = theme_script("document.documentElement.prepend(style);");
        assert!(theme.contains("if (document.documentElement) { apply(); return; }"));
        assert!(theme.contains("MutationObserver") && theme.contains("document.documentElement.prepend(style);"));
    }

    #[test]
    fn the_page_script_holds_the_bridge_only_on_a_themed_page() {
        let credential = nonce();
        let nonce = credentials(&credential).0;
        let url_page = page_script(&credential, RemotePeer::Ngterm, false, true, false);
        assert!(url_page.contains(nonce) && url_page.contains("'input'"));
        assert!(!url_page.contains(HANDLER), "a URL page gets no bridge");
        let file_page = page_script(&credential, RemotePeer::Ngterm, true, false, false);
        assert!(file_page.contains("data-ngterm") && file_page.contains(HANDLER));
        assert!(
            !file_page.contains(&format!("{WEBKIT_HANDLER};")),
            "core's scripts reach the closure's handler"
        );
        assert!(!file_page.contains("'request'"), "no relay without --js");
        assert!(
            page_script(&credential, RemotePeer::Ngterm, true, true, false).contains("data.ngterm !== 'request'"),
            "the --js relay"
        );
        assert!(helper_script(RemotePeer::Ngterm).starts_with("if (window.top === window)"));
    }
}
