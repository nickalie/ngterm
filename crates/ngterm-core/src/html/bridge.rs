//! A page's message turned into the socket's request (upstream's `HtmlBridge.swift`), and ngterm's scripts a page gets
//! with the answer it reads back (`Views/HtmlOverlayBridge.swift`). A page speaks the wire protocol and nothing else:
//! what it left out is filled from where it sits, and only there, so an explicit target, `active`, window or batch
//! resolves exactly as it would over the socket.
//!
//! The scripts name the app whose page they serve ([`super::HtmlOverlay::app`]): a page that an agterm origin opened is
//! written for `window.agterm`, `data-agterm` tags and `agterm:files`, every other page for ngterm's names.

use ngterm_proto::command::{
    AskCmd, BrowserCmd, CatalogCmd, FontCmd, HooksCmd, KeymapCmd, LiveCmd, RecentCmd, RemoteCmd, SessionCmd, UpdateCmd,
    WindowCmd,
};
use ngterm_proto::{Args, Command, RemotePeer, Request, Response};
use serde_json::Value;
use uuid::Uuid;

use crate::model::OverlayPane;
use crate::pane_env::uuid_string;

/// The script message handler's name a page posts to (upstream's `handlerName`).
pub const HANDLER_NAME: &str = "ngterm";
/// The script world ngterm's adapter runs in, apart from the page's own (upstream's `world`).
pub const WORLD: &str = "ngterm-bridge";

/// The adapter of a page's tags ([`adapter_script`]), run in [`WORLD`] so it works with the page's JavaScript off
/// and the page cannot replace it, while the DOM it listens on is shared with the page. Its submit and click listeners
/// run in the capture phase and cancel the default before anything awaits, so a tagged form never navigates. A button
/// inside a tagged form belongs to the form's submit; a tagged button elsewhere must be `type="button"`, or it would
/// submit an untagged form it sits in as well. A key is refused when it would take two values, because keeping either
/// one silently drops the other. `postMessage` answers with a promise: the handler is registered with a reply.
const ADAPTER_SCRIPT: &str = r"(() => {
  const handler = window.webkit.messageHandlers.ngterm;
  const show = (el, text) => {
    const selector = el.getAttribute('data-{app}-into');
    const into = selector ? document.querySelector(selector) : null;
    if (into) into.textContent = text;
  };
  const shown = (result) => {
    if (result && typeof result.text === 'string') return result.text;
    return JSON.stringify(result ?? {});
  };
  const formArgs = (form, args, submitter) => {
    const seen = new Set();
    for (const control of form.elements) {
      const name = control.name;
      if (!name || control.matches(':disabled')) continue;
      const type = (control.type || '').toLowerCase();
      if (['submit', 'button', 'reset', 'image'].includes(type) && control !== submitter) continue;
      if (type === 'file') throw new Error(`file inputs are not supported: ${name}`);
      if (type === 'radio' && !control.checked) continue;
      let value;
      if (type === 'checkbox') {
        value = control.checked;
      } else if (type === 'number') {
        if (control.value === '') continue;
        value = control.valueAsNumber;
        if (!Number.isFinite(value)) throw new Error(`not a number: ${name}`);
      } else if (control instanceof HTMLSelectElement && control.multiple) {
        const picked = Array.from(control.selectedOptions);
        if (picked.length > 1) throw new Error(`more than one value for ${name}`);
        if (picked.length === 0) continue;
        value = picked[0].value;
      } else {
        value = control.value;
      }
      if (seen.has(name)) throw new Error(`more than one value for ${name}`);
      seen.add(name);
      args[name] = value;
    }
    return args;
  };
  const send = (el, form, submitter) => {
    const body = {cmd: el.getAttribute('data-{app}')};
    const target = el.getAttribute('data-{app}-target');
    if (target !== null) body.target = target;
    try {
      const base = el.getAttribute('data-{app}-args');
      let args = base === null ? undefined : JSON.parse(base);
      if (form) args = formArgs(form, args ?? {}, submitter);
      if (args !== undefined) body.args = args;
    } catch (error) {
      show(el, error.message);
      return;
    }
    handler.postMessage(body).then((result) => show(el, shown(result)), (error) => show(el, error.message));
  };
  document.addEventListener('submit', (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement) || !form.hasAttribute('data-{app}')) return;
    event.preventDefault();
    send(form, form, event.submitter);
  }, true);
  document.addEventListener('click', (event) => {
    const el = event.target instanceof Element ? event.target.closest('[data-{app}]') : null;
    if (!el || el instanceof HTMLFormElement || el.closest('form[data-{app}]')) return;
    if (el instanceof HTMLButtonElement && el.type !== 'button') return;
    event.preventDefault();
    send(el, null, null);
  }, true);
})();";

/// A `--js` page's relay in the bridge's world. WPE (as `WebKitGTK`) names no frame on a script message, so the
/// handler is registered in ngterm's world alone, which neither page scripts nor frames reach, and the page's own
/// requests come through `window.postMessage`: this relay forwards only those whose source is the top window itself,
/// as upstream refuses requests from frames.
pub const RELAY_SCRIPT: &str = r"(() => {
  const handler = window.webkit.messageHandlers.ngterm;
  window.addEventListener('message', (event) => {
    const data = event.data;
    if (event.source !== window || !data || data.ngterm !== 'request') return;
    const answer = (fields) => window.postMessage(Object.assign({ngterm: 'reply', id: data.id}, fields), '*');
    handler.postMessage(data.body).then((result) => answer({result}),
      (error) => answer({error: String((error && error.message) || error)}));
  });
})();";

/// A `--js` page's `request` in its own world ([`helper_script`]), over the relay, where upstream posts to a second
/// registration of the handler; the second argument is the request envelope, not the arguments themselves.
const HELPER_SCRIPT: &str = r"(() => {
  let next = 0;
  const waiting = new Map();
  window.addEventListener('message', (event) => {
    const data = event.data;
    if (event.source !== window || !data || data.ngterm !== 'reply' || !waiting.has(data.id)) return;
    const {resolve, reject} = waiting.get(data.id);
    waiting.delete(data.id);
    if (typeof data.error === 'string') reject(new Error(data.error)); else resolve(data.result);
  });
  const request = (cmd, {target, args} = {}) => new Promise((resolve, reject) => {
    const body = {cmd};
    if (target !== undefined) body.target = target;
    if (args !== undefined) body.args = args;
    const id = ++next;
    waiting.set(id, {resolve, reject});
    try {
      window.postMessage({ngterm: 'request', id, body}, '*');
    } catch (error) {
      waiting.delete(id);
      reject(error);
    }
  });
  Object.defineProperty(window, '{app}', {value: Object.freeze({request}), enumerable: false});
})();";

/// Where a script names the app whose page it serves.
const APP: &str = "{app}";

/// The `data-ngterm` adapter (upstream's `adapterScript`); a page of an agterm origin has `data-agterm` tags.
#[must_use]
pub fn adapter_script(app: RemotePeer) -> String {
    ADAPTER_SCRIPT.replace(APP, app.name())
}

/// A `--js` page's `ngterm.request` (upstream's `helperScript`, the same entry point and envelope), `agterm.request` on
/// a page of an agterm origin.
#[must_use]
pub fn helper_script(app: RemotePeer) -> String {
    HELPER_SCRIPT.replace(APP, app.name())
}

/// The handler an accepting page's wait posts to (upstream's `HtmlOverlayFileDrop.handlerName`).
pub const FILES_HANDLER_NAME: &str = "ngtermFiles";
/// The rejection after which a wait starts again.
pub const DOCUMENT_CHANGED: &str = "document changed";

/// An `--accept-files` page's wait for its next drop or paste (upstream's `HtmlOverlayFileDrop.script`): `ask`, a
/// function, sends it and `deliver` hands on what settles it; both can use any name of the script around this one. The
/// files come as an answer, as script evaluated in the page would lend it a user gesture.
///
/// The first wait starts at `DOMContentLoaded`, after deferred and module scripts added their listeners, in the capture
/// phase so that a page cannot suppress it. A page back from the history cache may never see its old answer, so
/// `pageshow` starts a fresh wait there.
#[must_use]
pub fn files_wait_script(ask: &str, deliver: &str) -> String {
    format!(
        r"((ask, deliver) => {{
  let loop = 0;
  const arm = () => {{
    const mine = ++loop;
    ask().then((files) => {{
      if (mine !== loop) return;
      deliver(files);
      arm();
    }}, (error) => {{
      if (mine === loop && String((error && error.message) || error) === '{DOCUMENT_CHANGED}') arm();
    }});
  }};
  window.addEventListener('pagehide', () => {{ loop++; }});
  window.addEventListener('pageshow', (event) => {{ if (event.persisted) arm(); }});
  window.addEventListener('DOMContentLoaded', arm, {{once: true, capture: true}});
}})({ask}, {deliver});"
    )
}

/// A function that gives the page the files of one drop or paste as an `ngterm:files` event, `agterm:files` on a page of
/// an agterm origin. It takes what it calls before the page's scripts run.
#[must_use]
pub fn files_event(app: RemotePeer) -> String {
    format!(
        "((dispatch, FilesEvent) => (files) => {{ \
         dispatch(new FilesEvent('{}:files', {{detail: files}})); }})(window.dispatchEvent.bind(window), CustomEvent)",
        app.name()
    )
}

/// [`files_wait_script`] for [`WORLD`], where the handler is registered. `WebKit` gives the page's listeners the event
/// with a copy of its detail for their own world.
#[must_use]
pub fn files_relay_script(app: RemotePeer) -> String {
    files_wait_script(
        &format!("() => window.webkit.messageHandlers.{FILES_HANDLER_NAME}.postMessage(null)"),
        &files_event(app),
    )
}

/// The guard every frame of every page runs: it keeps a page from file choosers and from files pasted onto it, where
/// the engine cannot refuse them itself. It is defence in depth, not a boundary: the module docs of `ngterm-gpui`'s
/// `html_overlay/webview2/bridge.rs` name its known escapes. It takes every function it calls before the page's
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
/// listener report each paste it ends to an accepting page's host, which also ends a paste that shows
/// nothing, as a plain-text paste of files does.
pub const GUARD_SCRIPT: &str = include_str!("../../../../resources/html/file-guard.js");

/// Each needs more than one request and reply: a stream handed over, or work done after the reply.
const REFUSED: [Command; 6] = [
    Command::Live(LiveCmd::Present),
    Command::Catalog(CatalogCmd::Subscribe),
    Command::Session(SessionCmd::OverlayJobRun),
    Command::Session(SessionCmd::OverlayPageServe),
    Command::Live(LiveCmd::Reset),
    Command::Session(SessionCmd::CompanionPageAttach),
];
/// Commands that cannot default to the page's session.
const NOT_SESSION_TARGETED: [Command; 7] = [
    Command::Session(SessionCmd::New),
    Command::Session(SessionCmd::RemoteNew),
    Command::Session(SessionCmd::Go),
    Command::Session(SessionCmd::Undo),
    Command::Session(SessionCmd::CloseChecked),
    Command::Session(SessionCmd::OverlayJobRun),
    Command::Session(SessionCmd::OverlayPageServe),
];
/// Session commands outside the `session.` names; `ask.open` and `ask.agent` join them unless they ask in the
/// window's GUI.
const SESSION_TARGETED: [Command; 5] = [
    Command::Notify,
    Command::Font(FontCmd::Inc),
    Command::Font(FontCmd::Dec),
    Command::Font(FontCmd::Reset),
    Command::Keymap(KeymapCmd::Run),
];
/// The page's own overlay commands, which also get its pane. Resize is one, so a pane page's own request meets the pane
/// refusal instead of resizing the session's overlay.
const OWN_OVERLAY: [Command; 14] = [
    Command::Session(SessionCmd::OverlayClose),
    Command::Session(SessionCmd::OverlayReload),
    Command::Session(SessionCmd::OverlayResize),
    Command::Session(SessionCmd::OverlayNavigate),
    Command::Session(SessionCmd::OverlaySubmit),
    Command::Session(SessionCmd::OverlayHide),
    Command::Session(SessionCmd::OverlayShow),
    Command::Session(SessionCmd::OverlayToggle),
    Command::Session(SessionCmd::OverlayFollow),
    Command::Session(SessionCmd::OverlaySearch),
    Command::Session(SessionCmd::OverlayChanges),
    Command::Session(SessionCmd::OverlayFiles),
    Command::Session(SessionCmd::OverlayWrap),
    Command::Session(SessionCmd::OverlayExpand),
];
/// These take their window as `target`, not as `args.window`.
const WINDOW_TARGETED: [Command; 9] = [
    Command::Window(WindowCmd::Close),
    Command::Window(WindowCmd::Select),
    Command::Window(WindowCmd::Rename),
    Command::Window(WindowCmd::Delete),
    Command::Window(WindowCmd::Resize),
    Command::Window(WindowCmd::Move),
    Command::Window(WindowCmd::Zoom),
    Command::Window(WindowCmd::Fullscreen),
    Command::Window(WindowCmd::Minimize),
];
/// App-global commands that refuse any window.
const WINDOWLESS: [Command; 8] = [
    Command::Hooks(HooksCmd::Reload),
    Command::Hooks(HooksCmd::List),
    Command::Browser(BrowserCmd::Clear),
    Command::Browser(BrowserCmd::Links),
    Command::Recent(RecentCmd::List),
    Command::Recent(RecentCmd::Clear),
    Command::Update(UpdateCmd::Check),
    Command::Remote(RemoteCmd::List),
];
/// Their ids name something else (a remote session, dashboard cells, a Recent Closed entry), and they still land in a
/// local window.
const PLACED_LOCALLY: [Command; 4] = [
    Command::Live(LiveCmd::Attach),
    Command::Live(LiveCmd::AttachGroup),
    Command::Dashboard,
    Command::Recent(RecentCmd::Open),
];

/// Where a requesting page sits when its request arrives (upstream's `HtmlBridgePage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlBridgePage {
    /// The id of the window holding it, as the wire spells window ids.
    pub window: Option<String>,
    pub session: Uuid,
    /// The pane slot holding it; `None` for the session-wide one.
    pub pane: Option<OverlayPane>,
}

/// Why a page's message was not turned into a request (upstream's `HtmlBridgeError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlBridgeError {
    pub message: String,
}

impl HtmlBridgeError {
    /// A command a page cannot send (upstream's `HtmlBridgeError.unsupported`).
    fn unsupported(cmd: Command) -> Self {
        Self {
            message: format!("{cmd} cannot be sent from a page"),
        }
    }
}

/// The request a page's message `data` (JSON) makes, what it left out filled from where it sits (upstream's
/// `HtmlBridge.request(from:page:)`). It decodes through the socket's decoder, so a page and the socket get the same
/// `invalid request: ...` text.
///
/// # Errors
///
/// The message is not a request, or names a command a page cannot send.
pub fn request(data: &[u8], page: &HtmlBridgePage) -> Result<Request, HtmlBridgeError> {
    let decoded = crate::decode_request(data).map_err(|error| HtmlBridgeError {
        message: error.to_string(),
    })?;
    if REFUSED.contains(&decoded.cmd) {
        return Err(HtmlBridgeError::unsupported(decoded.cmd));
    }
    Ok(with_defaults(decoded, page))
}

/// Fills what an unaddressed request left out from where the page sits (upstream's `HtmlBridge.withDefaults`).
fn with_defaults(mut request: Request, page: &HtmlBridgePage) -> Request {
    let mut args = request.args.take().unwrap_or_default();
    let addressed = request.target.is_some() || args.targets.is_some() || args.window.is_some();
    if request.cmd == Command::Session(SessionCmd::OverlayReload) && args.current.is_none() {
        args.current = Some(true);
    }
    if PLACED_LOCALLY.contains(&request.cmd) {
        if args.window.is_none() {
            args.window.clone_from(&page.window);
        }
    } else if !addressed && !WINDOWLESS.contains(&request.cmd) {
        if is_session_targeted(request.cmd, &args) {
            request.target = Some(uuid_string(page.session));
            if OWN_OVERLAY.contains(&request.cmd) && args.pane.is_none() {
                args.pane = page.pane.map(|pane| pane.wire_name().to_owned());
            }
        } else if WINDOW_TARGETED.contains(&request.cmd) {
            request.target.clone_from(&page.window);
        } else {
            args.window.clone_from(&page.window);
        }
    }
    request.args = (args != Args::default()).then_some(args);
    request
}

/// Whether an unaddressed `cmd` acts on the page's own session (upstream's `HtmlBridge.isSessionTargeted`): a
/// `session.` command that addresses its session by `target`, a session command outside those names, or an ask that
/// asks in the terminal rather than the window's GUI.
fn is_session_targeted(cmd: Command, args: &Args) -> bool {
    if matches!(cmd, Command::Ask(AskCmd::Open | AskCmd::Agent)) {
        return args.style.as_deref() != Some("gui");
    }
    (cmd.wire_name().starts_with("session.") && !NOT_SESSION_TARGETED.contains(&cmd)) || SESSION_TARGETED.contains(&cmd)
}

/// The answer a page gets (upstream's `HtmlOverlayBridge.reply`): the result as a JSON object, `{}` without one (or
/// with one that is not a JSON container, which Foundation's `JSONSerialization` does not read back).
///
/// # Errors
///
/// The response's error, `request failed` when it has none.
pub fn reply(response: &Response) -> Result<Value, String> {
    if !response.ok {
        return Err(response.error.clone().unwrap_or_else(|| "request failed".to_owned()));
    }
    Ok(match &response.result {
        Some(result @ (Value::Object(_) | Value::Array(_))) => result.clone(),
        _ => Value::Object(serde_json::Map::new()),
    })
}

/// Whether request `body`, which `page` sent, goes to the machine that opened it (upstream's replica branch of
/// `handleBridgeRequest`): a file page shown for another machine acts there, except a page companion's reload or
/// navigation of itself, since each of its viewers shows its own copy (upstream's `ownPageCommandsLocal`).
#[must_use]
pub fn relays_to_origin(page: &super::HtmlOverlay, body: &str) -> bool {
    matches!(page.source, super::HtmlSource::Replica { .. }) && !(page.row && addresses_own_page(body))
}

/// A reload or navigation that names no target, batch or window, which the page means for itself; an explicit null
/// counts as absent, as the bridge reads it (upstream's `addressesOwnPage`).
#[must_use]
pub fn addresses_own_page(body: &str) -> bool {
    let Ok(Value::Object(request)) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let own = matches!(
        request.get("cmd").and_then(Value::as_str),
        Some("session.overlay.reload" | "session.overlay.navigate")
    );
    let named = |value: Option<&Value>| value.is_some_and(|value| !value.is_null());
    let args = request.get("args");
    own && !named(request.get("target"))
        && !named(args.and_then(|args| args.get("targets")))
        && !named(args.and_then(|args| args.get("window")))
}

/// The answer a page shown for another machine gets from the reply that machine sent as JSON text (upstream's
/// `HtmlOverlayBridge.reply(raw:)`): read untyped, so a result field this build does not know still reaches the page.
///
/// # Errors
///
/// `invalid reply` for text that is not a JSON object; the reply's error, `request failed` when it has none, for one
/// that is not ok.
pub fn shape_raw_reply(raw: &str) -> Result<Value, String> {
    let Ok(Value::Object(envelope)) = serde_json::from_str::<Value>(raw) else {
        return Err("invalid reply".to_owned());
    };
    if envelope.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(envelope
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_owned());
    }
    Ok(envelope
        .get("result")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new())))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Upstream's `HtmlOverlayRegistry.addressesOwnPage` and the `ownPageCommandsLocal` link of a page companion.
    #[test]
    fn only_a_page_companions_reload_or_navigation_of_itself_stays_here() {
        let own = [
            r#"{"cmd":"session.overlay.reload"}"#,
            r#"{"cmd":"session.overlay.navigate","target":null,"args":{"to":"back","window":null}}"#,
        ];
        let elsewhere = [
            r#"{"cmd":"session.overlay.reload","target":"active"}"#,
            r#"{"cmd":"session.overlay.navigate","args":{"targets":["a"]}}"#,
            r#"{"cmd":"session.overlay.reload","args":{"window":"W1"}}"#,
            r#"{"cmd":"session.overlay.result"}"#,
            "not json",
        ];
        for body in own {
            assert!(addresses_own_page(body), "{body}");
        }
        for body in elsewhere {
            assert!(!addresses_own_page(body), "{body}");
        }
        let source = super::super::HtmlSource::Replica {
            path: "/srv/r.html".to_owned(),
            content: crate::html::ReplicaContent::Html,
        };
        let mut page = super::super::HtmlOverlay::new(source, super::super::HtmlPageFlags::default());
        assert!(
            relays_to_origin(&page, own[0]),
            "a handed-over page's own reload acts on its origin"
        );
        page.row = true;
        assert!(!relays_to_origin(&page, own[0]));
        assert!(relays_to_origin(&page, elsewhere[0]));
        let url = super::super::web_url("https://example.com/").unwrap();
        let local = super::super::HtmlOverlay::new(
            super::super::HtmlSource::Url(url),
            super::super::HtmlPageFlags::default(),
        );
        assert!(
            !relays_to_origin(&local, elsewhere[0]),
            "a URL page has no origin to relay to"
        );
    }

    /// Upstream's `HtmlBridgeTests` fixture: a page in the right pane of a session in window `W1`.
    struct Fixture {
        session: Uuid,
        page: HtmlBridgePage,
    }

    impl Fixture {
        fn new() -> Self {
            let session = Uuid::new_v4();
            Self {
                session,
                page: HtmlBridgePage {
                    window: Some("W1".to_owned()),
                    session,
                    pane: Some(OverlayPane::Right),
                },
            }
        }

        fn build(&self, json: &str) -> Result<Request, HtmlBridgeError> {
            request(json.as_bytes(), &self.page)
        }

        fn request(&self, json: &str) -> Request {
            self.build(json).unwrap()
        }

        fn session_target(&self) -> String {
            uuid_string(self.session)
        }
    }

    fn window(request: &Request) -> Option<&str> {
        request.args.as_ref().and_then(|args| args.window.as_deref())
    }

    fn pane(request: &Request) -> Option<&str> {
        request.args.as_ref().and_then(|args| args.pane.as_deref())
    }

    fn targets(request: &Request) -> Option<Vec<String>> {
        request.args.as_ref().and_then(|args| args.targets.clone())
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn a_message_decodes_into_the_socket_request() {
        let built = Fixture::new().request(r#"{"cmd":"theme.set","args":{"name":"Dracula"}}"#);
        assert_eq!(built.cmd, Command::Theme(ngterm_proto::command::ThemeCmd::Set));
        assert_eq!(built.args.unwrap().name.as_deref(), Some("Dracula"));
    }

    #[test]
    fn an_unknown_command_or_wrong_type_gets_the_sockets_error_text() {
        let fixture = Fixture::new();
        let unknown = fixture.build(r#"{"cmd":"session.nope"}"#).unwrap_err();
        let wrong_type = fixture
            .build(r#"{"cmd":"session.overlay.resize","args":{"sizePercent":"big"}}"#)
            .unwrap_err();
        for error in [&unknown, &wrong_type] {
            assert!(error.message.starts_with("invalid request: "), "{}", error.message);
        }
        let socket = crate::decode_request(br#"{"cmd":"session.nope"}"#).unwrap_err();
        assert_eq!(unknown.message, socket.to_string());
        assert_eq!(
            unknown.message,
            "invalid request: Cannot initialize Command from invalid String value session.nope"
        );
    }

    #[test]
    fn an_untargeted_session_command_acts_on_the_pages_own_session() {
        let fixture = Fixture::new();
        for json in [
            r#"{"cmd":"session.rename","args":{"name":"build"}}"#,
            r#"{"cmd":"session.status","args":{"status":"completed"}}"#,
        ] {
            let built = fixture.request(json);
            assert_eq!(built.target, Some(fixture.session_target()), "{json}");
            assert_eq!(window(&built), None, "{json}");
        }
    }

    #[test]
    fn explicit_targets_windows_and_batches_are_kept_as_given() {
        let fixture = Fixture::new();
        let active = fixture.request(r#"{"cmd":"session.rename","target":"active","args":{"name":"x"}}"#);
        assert_eq!(active.target.as_deref(), Some("active"));
        let other = fixture.request(r#"{"cmd":"session.select","target":"9C41"}"#);
        assert_eq!(other.target.as_deref(), Some("9C41"));
        assert_eq!(window(&other), None);
        let batch = fixture.request(r#"{"cmd":"session.close","args":{"targets":["A","B"]}}"#);
        assert_eq!(batch.target, None);
        assert_eq!(targets(&batch), Some(strings(&["A", "B"])));
    }

    #[test]
    fn an_explicit_window_gets_no_page_session_or_pane() {
        let fixture = Fixture::new();
        let rename = fixture.request(r#"{"cmd":"session.rename","args":{"name":"x","window":"W2"}}"#);
        assert_eq!(rename.target, None);
        assert_eq!(window(&rename), Some("W2"));
        let close = fixture.request(r#"{"cmd":"session.overlay.close","args":{"window":"W2"}}"#);
        assert_eq!(close.target, None);
        assert_eq!(pane(&close), None);
    }

    #[test]
    fn the_window_is_filled_only_when_nothing_else_addresses_the_request() {
        let fixture = Fixture::new();
        let tree = fixture.request(r#"{"cmd":"tree"}"#);
        assert_eq!(window(&tree), Some("W1"));
        let go = fixture.request(r#"{"cmd":"session.go","args":{"to":"next"}}"#);
        assert_eq!(window(&go), Some("W1"));
        assert_eq!(go.target, None);
        let workspace = fixture.request(r#"{"cmd":"workspace.select","target":"WS"}"#);
        assert_eq!(window(&workspace), None);
    }

    #[test]
    fn a_command_refusing_any_window_gets_none() {
        let fixture = Fixture::new();
        for cmd in [
            "hooks.reload",
            "hooks.list",
            "browser.clear",
            "browser.links",
            "recent.list",
            "recent.clear",
            "remote.list",
            "update.check",
        ] {
            let built = fixture.request(&format!(r#"{{"cmd":"{cmd}"}}"#));
            assert_eq!(built.target, None, "{cmd}");
            assert_eq!(built.args, None, "{cmd}");
        }
    }

    #[test]
    fn a_new_remote_session_a_checked_close_or_an_undo_acts_on_the_pages_window_not_its_session() {
        let fixture = Fixture::new();
        for cmd in ["session.remote.new", "session.close.checked", "session.undo"] {
            let built = fixture.request(&format!(r#"{{"cmd":"{cmd}"}}"#));
            assert_eq!(built.target, None, "{cmd}");
            assert_eq!(window(&built), Some("W1"), "{cmd}");
        }
    }

    #[test]
    fn an_untargeted_window_command_acts_on_the_pages_window() {
        let fixture = Fixture::new();
        for cmd in [
            "window.close",
            "window.select",
            "window.rename",
            "window.delete",
            "window.resize",
            "window.move",
            "window.zoom",
            "window.fullscreen",
            "window.minimize",
        ] {
            let built = fixture.request(&format!(r#"{{"cmd":"{cmd}"}}"#));
            assert_eq!(built.target.as_deref(), Some("W1"), "{cmd}");
            assert_eq!(built.args, None, "{cmd}");
            let explicit = fixture.request(&format!(r#"{{"cmd":"{cmd}","target":"W2"}}"#));
            assert_eq!(explicit.target.as_deref(), Some("W2"), "{cmd}");
        }
    }

    #[test]
    fn an_untargeted_font_command_acts_on_the_pages_session() {
        let fixture = Fixture::new();
        for cmd in ["font.inc", "font.dec", "font.reset"] {
            let built = fixture.request(&format!(r#"{{"cmd":"{cmd}"}}"#));
            assert_eq!(built.target, Some(fixture.session_target()), "{cmd}");
            assert_eq!(window(&built), None, "{cmd}");
        }
    }

    /// A name-only `keymap.run` from a background page ran against the window's selected session.
    #[test]
    fn an_untargeted_keymap_run_acts_on_the_pages_session() {
        let fixture = Fixture::new();
        let built = fixture.request(r#"{"cmd":"keymap.run","args":{"name":"Deploy"}}"#);
        assert_eq!(built.target, Some(fixture.session_target()));
        assert_eq!(window(&built), None);
        let explicit = fixture.request(r#"{"cmd":"keymap.run","target":"other","args":{"name":"Deploy"}}"#);
        assert_eq!(explicit.target.as_deref(), Some("other"));
    }

    #[test]
    fn a_notification_acts_on_the_pages_session() {
        let fixture = Fixture::new();
        let built = fixture.request(r#"{"cmd":"notify","args":{"title":"t"}}"#);
        assert_eq!(built.target, Some(fixture.session_target()));
        assert_eq!(window(&built), None);
    }

    #[test]
    fn a_terminal_ask_goes_to_the_pages_session_and_a_gui_ask_to_its_window() {
        let fixture = Fixture::new();
        let terminal = fixture.request(r#"{"cmd":"ask.open","args":{"title":"t"}}"#);
        assert_eq!(terminal.target, Some(fixture.session_target()));
        let agent = fixture.request(r#"{"cmd":"ask.agent","args":{"title":"t"}}"#);
        assert_eq!(agent.target, Some(fixture.session_target()));
        let gui = fixture.request(r#"{"cmd":"ask.open","args":{"title":"t","style":"gui"}}"#);
        assert_eq!(gui.target, None);
        assert_eq!(window(&gui), Some("W1"));
    }

    #[test]
    fn attach_and_dashboard_keep_their_ids_and_land_in_the_pages_window() {
        let fixture = Fixture::new();
        let attach = fixture.request(r#"{"cmd":"live.attach","target":"REMOTE","args":{"host":"mac"}}"#);
        assert_eq!(attach.target.as_deref(), Some("REMOTE"));
        assert_eq!(window(&attach), Some("W1"));
        let group = fixture.request(r#"{"cmd":"live.attach.group","target":"REMOTE","args":{"host":"mac"}}"#);
        assert_eq!(group.target.as_deref(), Some("REMOTE"));
        assert_eq!(window(&group), Some("W1"));
        let dashboard = fixture.request(r#"{"cmd":"dashboard","args":{"targets":["A","B"]}}"#);
        assert_eq!(targets(&dashboard), Some(strings(&["A", "B"])));
        assert_eq!(window(&dashboard), Some("W1"));
        let elsewhere = fixture.request(r#"{"cmd":"dashboard","args":{"targets":["A"],"window":"W2"}}"#);
        assert_eq!(window(&elsewhere), Some("W2"));
    }

    /// The entry id names the entry, not where it goes: a page's `recent.open` reopens into its own window.
    #[test]
    fn recent_open_reopens_into_the_pages_window() {
        let fixture = Fixture::new();
        let newest = fixture.request(r#"{"cmd":"recent.open"}"#);
        assert_eq!(newest.target, None);
        assert_eq!(window(&newest), Some("W1"));
        let targeted = fixture.request(r#"{"cmd":"recent.open","target":"ab12"}"#);
        assert_eq!(targeted.target.as_deref(), Some("ab12"));
        assert_eq!(window(&targeted), Some("W1"));
        let elsewhere = fixture.request(r#"{"cmd":"recent.open","target":"ab12","args":{"window":"W2"}}"#);
        assert_eq!(window(&elsewhere), Some("W2"));
        let active = fixture.request(r#"{"cmd":"recent.open","args":{"window":"active"}}"#);
        assert_eq!(window(&active), Some("active"));
    }

    #[test]
    fn the_pane_is_filled_only_for_the_pages_own_overlay_commands() {
        let fixture = Fixture::new();
        for cmd in [
            "session.overlay.close",
            "session.overlay.reload",
            "session.overlay.navigate",
            "session.overlay.submit",
            "session.overlay.hide",
            "session.overlay.show",
            "session.overlay.toggle",
            "session.overlay.follow",
            "session.overlay.search",
            "session.overlay.changes",
            "session.overlay.files",
            "session.overlay.wrap",
            "session.overlay.expand",
            "session.overlay.resize",
        ] {
            let built = fixture.request(&format!(r#"{{"cmd":"{cmd}"}}"#));
            assert_eq!(built.target, Some(fixture.session_target()), "{cmd}");
            assert_eq!(pane(&built), Some("right"), "{cmd}");
        }
        let rename = fixture.request(r#"{"cmd":"session.rename","args":{"name":"x"}}"#);
        assert_eq!(pane(&rename), None);
        let targeted = fixture.request(r#"{"cmd":"session.overlay.close","target":"9C41"}"#);
        assert_eq!(pane(&targeted), None);
        let session_wide = HtmlBridgePage {
            window: Some("W1".to_owned()),
            session: fixture.session,
            pane: None,
        };
        let built = request(br#"{"cmd":"session.overlay.close"}"#, &session_wide).unwrap();
        assert_eq!(built.target, Some(fixture.session_target()));
        assert_eq!(built.args, None, "nothing left to carry");
    }

    #[test]
    fn reload_is_current_only_when_current_was_omitted() {
        let fixture = Fixture::new();
        let current = |json: &str| fixture.request(json).args.and_then(|args| args.current);
        assert_eq!(current(r#"{"cmd":"session.overlay.reload"}"#), Some(true));
        assert_eq!(
            current(r#"{"cmd":"session.overlay.reload","args":{"current":false}}"#),
            Some(false)
        );
    }

    #[test]
    fn stream_and_after_reply_commands_are_refused() {
        let fixture = Fixture::new();
        for cmd in [
            "live.present",
            "catalog.subscribe",
            "session.overlay.job.run",
            "session.overlay.page.serve",
            "live.reset",
            "session.companion.page.attach",
        ] {
            let error = fixture.build(&format!(r#"{{"cmd":"{cmd}"}}"#)).unwrap_err();
            assert_eq!(error.message, format!("{cmd} cannot be sent from a page"));
        }
    }

    #[test]
    fn a_windowless_page_leaves_the_window_out() {
        let page = HtmlBridgePage {
            window: None,
            session: Uuid::new_v4(),
            pane: None,
        };
        let tree = request(br#"{"cmd":"tree"}"#, &page).unwrap();
        assert_eq!(tree.target, None);
        assert_eq!(tree.args, None);
    }

    #[test]
    fn the_scripts_post_to_the_ngterm_handler() {
        let (adapter, helper) = (adapter_script(RemotePeer::Ngterm), helper_script(RemotePeer::Ngterm));
        for script in [adapter.as_str(), RELAY_SCRIPT] {
            assert!(script.starts_with("(() => {\n  const handler = window.webkit.messageHandlers.ngterm;\n"));
        }
        for script in [adapter.as_str(), RELAY_SCRIPT, helper.as_str()] {
            assert!(script.ends_with("\n})();"));
        }
        assert!(
            !helper.contains("messageHandlers"),
            "the page world reaches the handler only through the relay"
        );
        assert!(helper.contains(
            "Object.defineProperty(window, 'ngterm', {value: Object.freeze({request}), enumerable: false});"
        ));
        assert!(adapter.contains("if (el instanceof HTMLButtonElement && el.type !== 'button') return;"));
    }

    /// Upstream's `HtmlOverlayBridge` and `HtmlOverlayFileDrop` names; the handlers and the relay keep this build's, as no
    /// page reaches them.
    #[test]
    fn a_page_finds_the_names_of_the_app_that_opened_it_and_no_other() {
        for (app, other) in [(RemotePeer::Ngterm, "agterm"), (RemotePeer::Agterm, "ngterm")] {
            let own = app.name();
            let adapter = adapter_script(app);
            for attribute in ["", "-target", "-args", "-into"] {
                assert!(
                    adapter.contains(&format!("getAttribute('data-{own}{attribute}')")),
                    "{own}{attribute}"
                );
            }
            assert!(adapter.contains(&format!("closest('form[data-{own}]')")), "{own}");
            assert!(!adapter.contains(&format!("data-{other}")), "{own}");
            let helper = helper_script(app);
            assert!(helper.contains(&format!("defineProperty(window, '{own}', ")), "{own}");
            assert!(!helper.contains(&format!("window, '{other}'")), "{own}");
            let files = files_relay_script(app);
            assert!(files.contains(&format!("'{own}:files'")), "{own}");
            assert!(!files.contains(&format!("{other}:files")), "{own}");
            for script in [adapter, helper, files] {
                assert!(!script.contains(APP), "{own}");
            }
        }
    }

    #[test]
    fn the_wait_for_files_reaches_its_handler_from_ngterms_world_alone() {
        let relay = files_relay_script(RemotePeer::Ngterm);
        assert!(relay.contains("window.webkit.messageHandlers.ngtermFiles.postMessage(null)"));
        assert!(relay.contains("=== 'document changed') arm();"));
        assert!(relay.contains("window.addEventListener('DOMContentLoaded', arm, {once: true, capture: true});"));
        assert!(relay.contains("'ngterm:files'") && !relay.contains("window.postMessage"));
    }

    #[test]
    fn a_reply_is_the_result_object_or_the_error() {
        let result = json!({"id": "ABC", "text": "done"});
        assert_eq!(reply(&Response::with_result(result.clone())), Ok(result));
        assert_eq!(reply(&Response::success()), Ok(json!({})));
        assert_eq!(reply(&Response::with_result(json!("bare"))), Ok(json!({})));
        assert_eq!(
            reply(&Response::failure("no such session: x")),
            Err("no such session: x".to_owned())
        );
        let unexplained = Response {
            ok: false,
            result: Some(json!({"id": "x"})),
            error: None,
        };
        assert_eq!(reply(&unexplained), Err("request failed".to_owned()));
    }

    /// Upstream's `HtmlOverlayBridge.reply(raw:)` as `RemotePageChannelTests.testABridgeReplyComesBackAsTheOriginSentIt`
    /// and the linked replica's bridge use it.
    #[test]
    fn a_raw_reply_keeps_unknown_fields_and_shapes_its_failures() {
        assert_eq!(
            shape_raw_reply(r#"{"ok":true,"result":{"extra":{"nested":"kept"}}}"#),
            Ok(json!({"extra": {"nested": "kept"}}))
        );
        assert_eq!(shape_raw_reply(r#"{"ok":true}"#), Ok(json!({})));
        assert_eq!(shape_raw_reply("[1]"), Err("invalid reply".to_owned()));
        assert_eq!(shape_raw_reply("nope"), Err("invalid reply".to_owned()));
        assert_eq!(
            shape_raw_reply(r#"{"ok":false,"error":"no such session"}"#),
            Err("no such session".to_owned())
        );
        assert_eq!(shape_raw_reply(r#"{"ok":false}"#), Err("request failed".to_owned()));
    }
}
