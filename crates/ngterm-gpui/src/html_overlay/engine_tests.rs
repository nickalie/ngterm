//! The forwarding adapter against the real worker, with isolated storage and process exit.

use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ngterm_wpe_client::{Event, FrameMode, HostConfig, InjectionTime, MessageHandler, Settings};

use super::*;

const CHILD: &str = "html_overlay::engine::tests::real_engine_child";
const WAIT: Duration = Duration::from_secs(30);
/// The child's exit code when it ran and passed: a stale `CHILD` selects no test, and that exits 0.
const PASSED: i32 = 77;

#[test]
fn engine_commands_reach_webkit_and_its_replies_reach_the_page() {
    let home = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", CHILD, "--ignored", "--nocapture"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in [
        "PATH",
        "LD_LIBRARY_PATH",
        "LLVM_PROFILE_FILE",
        "DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (key, directory) in [
        ("HOME", "home"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_RUNTIME_DIR", "run"),
    ] {
        let path = home.path().join(directory);
        std::fs::create_dir(&path).unwrap();
        command.env(key, path);
    }
    command.env("HTML_ENGINE_CHILD", "1").env("LIBGL_ALWAYS_SOFTWARE", "1");
    let child = command.spawn().unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let (send, received) = mpsc::channel();
    let waiter = std::thread::spawn(move || send.send(child.wait_with_output()).unwrap());
    let output = received.recv_timeout(Duration::from_secs(120));
    if output.is_err() {
        // SAFETY: the pid is our unreaped child; this ends only that isolated test process (bwrap ends it with itself).
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    waiter.join().unwrap();
    let output = output.expect("the engine child exceeded its deadline").unwrap();
    assert_eq!(
        output.status.code(),
        Some(PASSED),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Fixture {
    engine: Engine,
    queue: async_channel::Receiver<Event>,
    events: mpsc::Receiver<Event>,
    pump: std::thread::JoinHandle<()>,
}

impl Fixture {
    fn start() -> Self {
        let worker = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("ngterm-web");
        ngterm_wpe_client::worker::pin_worker_path(&worker).unwrap();
        let (host, queue) = Host::start_worker(
            &HostConfig {
                frames: FrameMode::Shm,
                schemes: vec!["overlay-test".to_owned()],
            },
            &ngterm_wpe_client::EngineSource::System,
        )
        .unwrap();
        let (send, events) = mpsc::channel();
        let input = queue.clone();
        let pump = std::thread::spawn(move || {
            while let Ok(event) = input.recv_blocking() {
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        Self {
            engine: Engine(Arc::new(host)),
            queue,
            events,
            pump,
        }
    }

    fn wait(&self, wanted: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + WAIT;
        loop {
            let event = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the engine event did not arrive");
            match &event {
                Event::Policy(request) => self.engine.decide_policy(request.token, true),
                Event::Frame(frame) => self.engine.presenter()(frame.view, frame.buffer),
                Event::SchemeRequest(request) if request.uri == PICTURE => {
                    self.engine.finish_scheme_request(request.token, SchemeResponse::Bytes {
                        data: picture(),
                        mime: "image/png".to_owned(),
                    });
                }
                Event::SchemeRequest(request) if request.uri == PDF => {
                    self.engine.finish_scheme_request(request.token, SchemeResponse::Bytes {
                        data: crate::html_overlay::test_model::pdf(),
                        mime: "application/pdf".to_owned(),
                    });
                }
                Event::SchemeRequest(request) => self.engine.finish_scheme_request(request.token, SchemeResponse::Bytes {
                    data: b"<title>Loaded</title><input id='field'><script>window.keys=[];document.onkeydown=e=>keys.push(e.key)</script>".to_vec(),
                    mime: "text/html".to_owned(),
                }),
                Event::ScriptMessage(message) => self.engine.reply_script_message(message.token, Ok("{\"answer\":42}".to_owned())),
                _ => {}
            }
            if wanted(&event) {
                return event;
            }
        }
    }

    fn loaded(&self, view: ViewId) {
        self.wait(
            |event| matches!(event, Event::Load { view: id, event: ngterm_wpe_client::LoadEvent::Finished } if *id == view),
        );
    }

    fn evaluate(&self, view: ViewId, script: &str) -> String {
        self.evaluate_answer(view, script)
            .unwrap()
            .unwrap_or_else(|| panic!("script returned undefined: {script}"))
    }

    fn evaluate_answer(&self, view: ViewId, script: &str) -> ngterm_wpe_client::Evaluation {
        self.evaluate_in(view, script, None)
    }

    fn evaluate_in(&self, view: ViewId, script: &str, world: Option<&str>) -> ngterm_wpe_client::Evaluation {
        let queue = self
            .engine
            .0
            .evaluate(view, script.to_owned(), world.map(str::to_owned));
        let input = queue.clone();
        let (send, receive) = mpsc::channel();
        let task = std::thread::spawn(move || {
            let _ = send.send(input.recv_blocking());
        });
        let answer = receive.recv_timeout(WAIT);
        queue.close();
        task.join().unwrap();
        answer.expect("the script exceeded its deadline").unwrap()
    }

    fn stop(self) {
        self.engine.shut_down();
        assert!(self.queue.is_closed(), "shutdown ends the engine event stream");
        self.queue.close();
        self.pump.join().unwrap();
    }
}

#[test]
#[ignore = "run by engine_commands_reach_webkit_and_its_replies_reach_the_page in an isolated process"]
fn real_engine_child() {
    if std::env::var_os("HTML_ENGINE_CHILD").is_none() {
        return;
    }
    let result = std::panic::catch_unwind(|| {
        let fixture = Fixture::start();
        let session = fixture.engine.create_session(SessionSpec::Ephemeral);
        let spec = ViewSpec {
            session,
            geometry: Geometry {
                width: 300,
                height: 200,
                scale: 1.0,
            },
            settings: Settings::overlay(true),
            scripts: Vec::new(),
            message_handlers: vec![MessageHandler {
                name: "test".to_owned(),
                world: None,
            }],
            zoom: 1.0,
            background: None,
            block_network: false,
        };
        let view = fixture.engine.create_view(spec.clone());
        history_and_scripts(&fixture, view);
        input_and_geometry(&fixture, view);
        pdf_page(&fixture, session);
        viewer_escape(&fixture, session);
        text_escape_steps_back(&fixture, session);
        fixture.engine.clear_session(session);
        let cleared =
            fixture.wait(|event| matches!(event, Event::SessionCleared { session: id, .. } if *id == session));
        assert!(matches!(cleared, Event::SessionCleared { result: Ok(()), .. }));
        fixture.engine.close_view(view);
        assert_eq!(fixture.evaluate_answer(view, "1"), Err("no such page".to_owned()));
        fixture.engine.drop_session(session);
        let refused = fixture.engine.create_view(spec);
        let error = fixture.wait(|event| matches!(event, Event::ViewFailed { view, .. } if *view == refused));
        assert!(matches!(error, Event::ViewFailed { message, .. } if message == "no such browser store"));
        fixture.stop();
    });
    std::process::exit(if result.is_ok() { PASSED } else { 101 });
}

fn history_and_scripts(fixture: &Fixture, view: ViewId) {
    let web = &fixture.engine;
    web.load(view, Load::Uri("overlay-test:///first".to_owned()));
    fixture.loaded(view);
    assert_eq!(fixture.evaluate(view, "document.title"), "\"Loaded\"");
    web.load(view, Load::Uri("overlay-test:///second".to_owned()));
    fixture.loaded(view);
    web.go_back(view);
    fixture.loaded(view);
    assert_eq!(fixture.evaluate(view, "location.pathname"), "\"/first\"");
    web.go_forward(view);
    fixture.loaded(view);
    assert_eq!(fixture.evaluate(view, "location.pathname"), "\"/second\"");
    web.set_scripts(
        view,
        vec![UserScript {
            source: "window.injected=73".to_owned(),
            time: InjectionTime::Start,
            world: None,
            all_frames: false,
        }],
    );
    web.reload(view);
    fixture.loaded(view);
    assert_eq!(fixture.evaluate(view, "window.injected"), "73");
    fixture.evaluate(
        view,
        "window.webkit.messageHandlers.test.postMessage({}).then(x=>window.webkit.messageHandlers.test.postMessage({resolved:x}));0",
    );
    fixture.wait(|event| matches!(event, Event::ScriptMessage(_)));
    let resolved = fixture.wait(|event| matches!(event, Event::ScriptMessage(_)));
    assert!(
        matches!(resolved, Event::ScriptMessage(message) if message.body.as_deref() == Some("{\"resolved\":{\"answer\":42}}"))
    );
}

fn input_and_geometry(fixture: &Fixture, view: ViewId) {
    let web = &fixture.engine;
    web.set_geometry(
        view,
        Geometry {
            width: 600,
            height: 300,
            scale: 1.0,
        },
    );
    web.set_zoom(view, 2.0);
    web.set_visible(view, false);
    web.set_visible(view, true);
    web.set_focused(view, true);
    fixture.evaluate(view, "document.getElementById('field').focus();0");
    fixture.evaluate(view, "field.addEventListener('compositionstart',()=>document.title='composing');field.addEventListener('compositionend',e=>document.title='composed:'+e.data);0");
    for kind in [
        ngterm_wpe_client::PointerKind::Down(ngterm_wpe_client::Button::Primary),
        ngterm_wpe_client::PointerKind::Up(ngterm_wpe_client::Button::Primary),
    ] {
        web.input(
            view,
            Input::Pointer(ngterm_wpe_client::Pointer {
                kind,
                x: 20.,
                y: 20.,
                modifiers: ngterm_wpe_client::Modifiers::empty(),
            }),
        );
    }
    web.ime_preedit(view, "preedit".to_owned(), 7);
    fixture.wait(|event| matches!(event, Event::Page { page, .. } if page.title.as_deref() == Some("composing")));
    web.ime_commit(view, "committed".to_owned());
    fixture
        .wait(|event| matches!(event, Event::Page { page, .. } if page.title.as_deref() == Some("composed:committed")));
    assert_eq!(
        fixture.evaluate(view, "document.getElementById('field').value"),
        "\"committed\""
    );
    fixture.evaluate(
        view,
        "field.addEventListener('input',()=>document.title='input:'+field.value);0",
    );
    web.set_clipboard("pasted".to_owned());
    web.editing_command(view, EditingCommand::SelectAll);
    web.editing_command(view, EditingCommand::Paste);
    fixture.wait(|event| matches!(event, Event::Page { page, .. } if page.title.as_deref() == Some("input:pasted")));
    assert_eq!(
        fixture.evaluate(view, "document.getElementById('field').value"),
        "\"pasted\""
    );
    fixture.evaluate(view, "window.keys=[];0");
    web.input(
        view,
        Input::Key(ngterm_wpe_client::Key {
            pressed: true,
            keyval: 0xff1b,
            keycode: None,
            modifiers: ngterm_wpe_client::Modifiers::empty(),
        }),
    );
    assert_eq!(
        fixture.evaluate(view, "JSON.stringify(window.keys)"),
        "\"[\\\"Escape\\\"]\""
    );
    assert_eq!(fixture.evaluate(view, "innerWidth"), "300");
    // an SHM engine leaves the page alone (a dmabuf one would reload it): its script state stays
    web.fall_back_to_shm(view);
    assert_eq!(
        fixture.evaluate(view, "JSON.stringify(window.keys)"),
        "\"[\\\"Escape\\\"]\""
    );
}

/// Where the fixture serves [`picture`].
const PICTURE: &str = "overlay-test://picture/a.png";

/// A 1x1 PNG.
fn picture() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0xc0, 0x30, 0x30, 0xff]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// A viewer page's view in `session`: its renderer for `source` in the renderer's world, heard on the renderer's handler.
fn viewer_view(fixture: &Fixture, session: SessionId, source: &ngterm_core::html::HtmlSource) -> ViewId {
    fixture.engine.create_view(ViewSpec {
        session,
        geometry: Geometry {
            width: 300,
            height: 200,
            scale: 1.0,
        },
        settings: Settings::overlay(false),
        scripts: vec![UserScript {
            source: super::super::documents::renderer(source).unwrap(),
            time: InjectionTime::End,
            world: Some(super::super::documents::WORLD.to_owned()),
            all_frames: false,
        }],
        message_handlers: vec![MessageHandler {
            name: ngterm_core::html::text_bridge::HANDLER.to_owned(),
            world: Some(super::super::documents::WORLD.to_owned()),
        }],
        zoom: 1.0,
        background: None,
        block_network: false,
    })
}

/// An Esc press and its release, as the element forwards them.
fn press_escape(fixture: &Fixture, view: ViewId) {
    press(fixture, view, 0xff1b);
}

fn press(fixture: &Fixture, view: ViewId, keyval: u32) {
    for pressed in [true, false] {
        fixture.engine.input(
            view,
            Input::Key(ngterm_wpe_client::Key {
                pressed,
                keyval,
                keycode: None,
                modifiers: ngterm_wpe_client::Modifiers::empty(),
            }),
        );
    }
}

/// The next report of `view`'s renderer.
fn next_report(fixture: &Fixture, view: ViewId) -> String {
    match fixture.wait(|event| matches!(event, Event::ScriptMessage(message) if message.view == view)) {
        Event::ScriptMessage(message) => message.body.unwrap_or_default(),
        _ => unreachable!(),
    }
}

/// Upstream's #1110 on a text page: with a search shown, the first Esc clears it and closes nothing; the next one is
/// left unhandled and reported.
fn text_escape_steps_back(fixture: &Fixture, session: SessionId) {
    use ngterm_core::html::text_page::{PageState, SearchState};
    let source = ngterm_core::html::HtmlSource::Text {
        path: "/a.txt".to_owned(),
        line: None,
    };
    let view = viewer_view(fixture, session, &source);
    let search = SearchState {
        query: "a".to_owned(),
        revision: 1,
        current: 0,
    };
    let state = PageState {
        search: Some(&search),
        ..PageState::default()
    };
    let html = ngterm_core::html::text_page::html(
        "alpha\nbeta\n",
        None,
        None,
        &super::super::documents::text_style(),
        &state,
    );
    fixture.engine.load(view, Load::Html { html, base_uri: None });
    fixture.loaded(view);
    fixture.engine.set_focused(view, true);
    let search_field = "document.querySelector('.ngterm-search input').value";
    let world = Some(super::super::documents::WORLD);
    assert_eq!(
        fixture.evaluate_in(view, search_field, world),
        Ok(Some("\"a\"".to_owned()))
    );
    fixture
        .evaluate_in(
            view,
            "document.body.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', repeat: true, bubbles: true}));0",
            world,
        )
        .unwrap();
    assert_eq!(
        fixture.evaluate_in(view, search_field, world),
        Ok(Some("\"a\"".to_owned())),
        "a held Esc's repeat leaves the search"
    );
    press_escape(fixture, view);
    loop {
        let report = next_report(fixture, view);
        assert!(
            !super::super::documents::escape_report(&report),
            "the first Esc clears the search"
        );
        if report == r#"{"search":""}"# {
            break;
        }
    }
    press_escape(fixture, view);
    while !super::super::documents::escape_report(&next_report(fixture, view)) {}
    fixture.engine.close_view(view);
}

/// An image page's document, the picture behind its policy as the page builds it, runs its Esc report in the renderer's
/// world, which posts an Esc no layer took on the renderer's handler (#1110).
fn viewer_escape(fixture: &Fixture, session: SessionId) {
    let source = ngterm_core::html::HtmlSource::Image {
        path: "/a.png".to_owned(),
    };
    let view = viewer_view(fixture, session, &source);
    let html = ngterm_core::html::image_page::html_at(&url::Url::parse(PICTURE).unwrap());
    fixture.engine.load(view, Load::Html { html, base_uri: None });
    fixture.loaded(view);
    assert_eq!(
        fixture.evaluate_in(
            view,
            "document.images[0].naturalWidth",
            Some(super::super::documents::WORLD)
        ),
        Ok(Some("1".to_owned())),
        "the picture loads behind the page's policy"
    );
    fixture.engine.set_focused(view, true);
    press_escape(fixture, view);
    assert!(super::super::documents::escape_report(&next_report(fixture, view)));
    fixture.engine.close_view(view);
}

const PDF: &str = "overlay-test:///pdf/1";
/// A file with a PDF signature and nothing of a PDF file behind it.
const DAMAGED_PDF: &str = "overlay-test:///pdf/damaged";
/// A file that asks for a password.
const LOCKED_PDF: &str = "overlay-test:///pdf/locked";

/// Posts what the viewer's open password prompt says, and then why the viewer gave the file up: its listener comes after
/// `pdf-viewer.js`'s, whose report goes first. The key `x` answers the prompt with a wrong password.
const PDF_PROMPT: &str = r"(() => {
  if (location.protocol !== 'webkit-pdfjs-viewer:') return;
  const post = (body) => window.webkit.messageHandlers.state.postMessage(body);
  let last;
  setInterval(() => {
    if (!document.getElementById('passwordDialog').open) return;
    const prompt = document.getElementById('passwordText').dataset.l10nId;
    if (prompt === last) return;
    if (!last) window.PDFViewerApplication.eventBus.on('documenterror', ({ reason }) => post({ error: reason }));
    last = prompt;
    post({ prompt });
  }, 50);
  window.addEventListener('keydown', (event) => {
    if (event.key !== 'x' || !document.getElementById('passwordDialog').open) return;
    event.preventDefault();
    document.getElementById('password').value = 'x';
    document.getElementById('passwordSubmit').click();
  });
})();";

/// What the viewer's frame shows, posted once its text and annotations are there, and then each change of its open layer.
/// The key `f` clicks its search button (`WebKit` turns off its Ctrl+F), `d` opens its document properties,
/// `n` posts where its note is, `w` how many device pixels wide the file's page is, and `p` changes between the fit of a
/// whole page and the first fit, of its width.
const PDF_STATE: &str = r"(() => {
  if (location.protocol !== 'webkit-pdfjs-viewer:') return;
  const shown = (id) => document.getElementById(id)?.getClientRects().length > 0;
  const timer = setInterval(() => {
    const field = document.querySelector('.annotationLayer input');
    const link = document.querySelector('.annotationLayer a');
    if (!field || !link || !document.hasFocus()) return;
    clearInterval(timer);
    window.webkit.messageHandlers.state.postMessage({
      text: document.querySelector('.textLayer').textContent,
      field: field.value,
      scheme: getComputedStyle(document.documentElement).colorScheme,
      buttons: ['printButton', 'downloadButton', 'editorModeButtons'].filter(shown),
    });
    const { overlayManager, findBar, pdfDocumentProperties } = window.PDFViewerApplication;
    window.addEventListener('keydown', (event) => {
      if (event.key === 'f' && shown('viewFindButton')) document.getElementById('viewFindButton').click();
      if (event.key === 'd') pdfDocumentProperties.open();
      if (event.key === 'p') {
        const viewer = window.PDFViewerApplication.pdfViewer;
        viewer.currentScaleValue = viewer.currentScaleValue === 'page-fit' ? 'page-width' : 'page-fit';
      }
      if (event.key === 'w') {
        const { width } = document.querySelector('.page').getBoundingClientRect();
        window.webkit.messageHandlers.state.postMessage({ width: Math.round(width * devicePixelRatio) });
      }
      if (event.key === 'n') {
        const { x, y, width, height } = document.querySelector('.textAnnotation').getBoundingClientRect();
        window.webkit.messageHandlers.state.postMessage([x + width / 2, y + height / 2]);
      }
    });
    let last = 'none';
    setInterval(() => {
      const note = document.querySelector('.popupAnnotation:not([hidden])');
      const layer = overlayManager.active ? 'dialog' : findBar.opened ? 'find' : note ? 'note' : 'none';
      if (layer !== last) window.webkit.messageHandlers.state.postMessage({ layer });
      last = layer;
    }, 50);
  }, 50);
})();";

/// The events of a PDF page's view until `wanted` picks one, every load allowed but the web's.
fn pdf_event<T>(fixture: &Fixture, what: &str, mut wanted: impl FnMut(&Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = fixture
            .events
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("the PDF page never came to: {what}"));
        let found = wanted(&event);
        match event {
            Event::Policy(request) => {
                let web = format!("{:?}", request.kind).contains("https://");
                fixture.engine.decide_policy(request.token, !web);
            }
            Event::Frame(frame) => fixture.engine.presenter()(frame.view, frame.buffer),
            Event::SchemeRequest(request) => fixture.engine.finish_scheme_request(
                request.token,
                SchemeResponse::Bytes {
                    data: match request.uri.as_str() {
                        DAMAGED_PDF => b"%PDF-1.7\nnothing".to_vec(),
                        LOCKED_PDF => crate::html_overlay::test_model::locked_pdf(),
                        _ => crate::html_overlay::test_model::pdf(),
                    },
                    mime: "application/pdf".to_owned(),
                },
            ),
            Event::ScriptMessage(message) => fixture
                .engine
                .reply_script_message(message.token, Ok("null".to_owned())),
            _ => {}
        }
        if let Some(found) = found {
            return found;
        }
    }
}

fn pdf_message(fixture: &Fixture, handler: &str) -> String {
    pdf_event(fixture, handler, |event| match event {
        Event::ScriptMessage(message) if message.handler == handler => message.body.clone(),
        _ => None,
    })
}

/// An Esc closes the viewer's find bar, dialog or clicked note and reports nothing.
fn pdf_layers_step_back(fixture: &Fixture, view: ViewId) {
    let layer = || {
        pdf_event(fixture, "its next message", |event| match event {
            Event::ScriptMessage(message) => message.body.clone(),
            _ => None,
        })
    };
    for (key, opened) in [('f', r#"{"layer":"find"}"#), ('d', r#"{"layer":"dialog"}"#)] {
        press(fixture, view, u32::from(key));
        assert_eq!(layer(), opened);
        press_escape(fixture, view);
        assert_eq!(layer(), r#"{"layer":"none"}"#, "the Esc closes the layer alone");
    }
    press(fixture, view, u32::from('n'));
    let (x, y) = serde_json::from_str(&layer()).unwrap();
    click_at(fixture, view, x, y);
    assert_eq!(layer(), r#"{"layer":"note"}"#);
    press_escape(fixture, view);
    assert_eq!(layer(), r#"{"layer":"none"}"#, "the Esc closes the note alone");
}

/// How many device pixels wide the viewer shows the file's page, once it is `wanted`.
fn pdf_width(fixture: &Fixture, view: ViewId, wanted: impl Fn(f64) -> bool) -> f64 {
    let deadline = Instant::now() + WAIT;
    loop {
        press(fixture, view, u32::from('w'));
        let answer: serde_json::Value = serde_json::from_str(&pdf_message(fixture, "state")).unwrap();
        let width = answer["width"].as_f64().unwrap();
        if wanted(width) {
            return width;
        }
        assert!(Instant::now() < deadline, "the file stays {width} pixels wide");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The page's zoom grows and shrinks the file as it does a web page, and a load at a zoom shows it at that zoom. So
/// does the fit of a whole page, which the height of the view limits.
fn pdf_zoom(fixture: &Fixture, view: ViewId) {
    let actual = pdf_width(fixture, view, |width| width > 0.0);
    let at = |zoom: f64| {
        let expected = actual * zoom;
        move |width: f64| (width - expected).abs() <= expected * 0.02
    };
    press(fixture, view, u32::from('p'));
    let whole = pdf_width(fixture, view, |width| width < actual);
    for zoom in [2.0, 0.5, 1.0] {
        fixture.engine.set_zoom(view, zoom);
        pdf_width(fixture, view, |width| {
            (width - whole * zoom).abs() <= whole * zoom * 0.02
        });
    }
    press(fixture, view, u32::from('p'));
    for zoom in [1.0, 2.0, 0.5, 2.0] {
        fixture.engine.set_zoom(view, zoom);
        pdf_width(fixture, view, at(zoom));
    }
    fixture.engine.load(view, Load::Uri(PDF.to_owned()));
    pdf_event(fixture, "its load at a zoom", |event| match event {
        Event::ScriptMessage(message) => message.body.as_ref().filter(|body| body.contains("text")).map(|_| ()),
        _ => None,
    });
    pdf_width(fixture, view, at(2.0));
    fixture.engine.set_zoom(view, 1.0);
    pdf_width(fixture, view, at(1.0));
}

/// A reader who cancels the password prompt, at once or after a wrong password, gets no report of an unreadable file.
fn pdf_password(fixture: &Fixture, view: ViewId) {
    let next = || {
        pdf_event(fixture, "its password prompt", |event| match event {
            Event::ScriptMessage(message) => message.body.clone(),
            _ => None,
        })
    };
    for (wrong, reason) in [(false, "No password given"), (true, "Incorrect Password")] {
        fixture.engine.load(view, Load::Uri(LOCKED_PDF.to_owned()));
        assert_eq!(next(), r#"{"prompt":"pdfjs-password-label"}"#);
        if wrong {
            press(fixture, view, u32::from('x'));
            assert_eq!(next(), r#"{"prompt":"pdfjs-password-invalid"}"#);
        }
        press_escape(fixture, view);
        assert_eq!(next(), format!(r#"{{"error":"{reason}"}}"#));
    }
}

/// A file the viewer cannot read is reported.
fn pdf_damaged(fixture: &Fixture, view: ViewId) {
    fixture.engine.load(view, Load::Uri(DAMAGED_PDF.to_owned()));
    let report = pdf_message(fixture, ngterm_core::html::text_bridge::HANDLER);
    assert!(super::super::documents::unreadable_report(&report), "{report}");
}

/// The scripts a PDF page runs, with those that tell this test what its viewer shows.
fn pdf_scripts(source: &ngterm_core::html::HtmlSource) -> Vec<UserScript> {
    let script = |source: String, world: Option<&str>, time| UserScript {
        source,
        time,
        world: world.map(str::to_owned),
        all_frames: true,
    };
    vec![
        script(
            super::super::documents::pdf_viewer_script(true),
            None,
            InjectionTime::Start,
        ),
        script(PDF_STATE.to_owned(), None, InjectionTime::End),
        script(PDF_PROMPT.to_owned(), None, InjectionTime::End),
        script(
            super::super::documents::pdf_renderer(source).unwrap(),
            Some(super::super::documents::WORLD),
            InjectionTime::End,
        ),
    ]
}

/// `WebKit`'s own viewer shows a PDF page: its scripts stay off, nothing prints, saves or edits it, its link asks the
/// policy, and an Esc is reported with the keyboard where the page starts and after a click into the viewer.
fn pdf_page(fixture: &Fixture, session: SessionId) {
    let source = ngterm_core::html::HtmlSource::Pdf {
        path: "/not-read.pdf".to_owned(),
    };
    let view = fixture.engine.create_view(ViewSpec {
        session,
        geometry: Geometry {
            width: 600,
            height: 400,
            scale: 1.0,
        },
        settings: Settings::overlay(true),
        scripts: pdf_scripts(&source),
        message_handlers: vec![
            MessageHandler {
                name: "state".to_owned(),
                world: None,
            },
            MessageHandler {
                name: ngterm_core::html::text_bridge::HANDLER.to_owned(),
                world: Some(super::super::documents::WORLD.to_owned()),
            },
        ],
        zoom: 1.0,
        background: None,
        block_network: true,
    });
    fixture.engine.load(view, Load::Uri(PDF.to_owned()));
    fixture.engine.set_visible(view, true);
    fixture.engine.set_focused(view, true);
    let state: serde_json::Value = serde_json::from_str(&pdf_message(fixture, "state")).unwrap();
    assert_eq!(
        state,
        serde_json::json!({"text": "ngterm pdf page", "field": "still", "scheme": "dark", "buttons": []})
    );
    pdf_zoom(fixture, view);
    pdf_layers_step_back(fixture, view);
    press_escape(fixture, view);
    let report = pdf_message(fixture, ngterm_core::html::text_bridge::HANDLER);
    assert!(super::super::documents::escape_report(&report), "{report}");
    click_at(fixture, view, 300.0, 200.0);
    let overlay = ngterm_core::html::HtmlOverlay::new(source, ngterm_core::html::HtmlPageFlags::default());
    pdf_event(fixture, "the click on its link", |event| match event {
        Event::Policy(request) => match &request.kind {
            ngterm_wpe_client::PolicyKind::Navigation { uri, navigation, .. }
                if uri == "https://example.com/linked" =>
            {
                assert_eq!(*navigation, ngterm_wpe_client::NavigationType::LinkClicked);
                Some(())
            }
            ngterm_wpe_client::PolicyKind::Response { uri, main_frame, .. } if !main_frame => {
                assert!(super::super::policy::is_pdf_viewer_frame(uri, &overlay), "{uri}");
                None
            }
            _ => None,
        },
        _ => None,
    });
    press_escape(fixture, view);
    let report = pdf_message(fixture, ngterm_core::html::text_bridge::HANDLER);
    assert!(super::super::documents::escape_report(&report), "{report}");
    pdf_password(fixture, view);
    pdf_damaged(fixture, view);
    fixture.engine.close_view(view);
}

fn click_at(fixture: &Fixture, view: ViewId, x: f64, y: f64) {
    use ngterm_wpe_client::{Button, Pointer, PointerKind};
    for kind in [
        PointerKind::Move,
        PointerKind::Down(Button::Primary),
        PointerKind::Up(Button::Primary),
    ] {
        fixture.engine.input(
            view,
            Input::Pointer(Pointer {
                kind,
                x,
                y,
                modifiers: ngterm_wpe_client::Modifiers::empty(),
            }),
        );
    }
}
