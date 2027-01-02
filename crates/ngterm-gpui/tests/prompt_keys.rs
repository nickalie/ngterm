//! The keys and the clicks that wait for the app while a program asks for the clipboard, in a real window: the user made
//! them before the prompt was on the screen. Thus such a key goes to the program, such a click does nothing, and none
//! answers the prompt. The same input after that answers it.
//! In some cases the user makes them during the first frame of the prompt, and only their time tells that.
//! The input comes through the system's own queue, and the main thread is busy while they arrive. It runs without a
//! harness because GPUI wants the main thread.
#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    if std::env::args().any(|arg| arg == prompt_keys::PROGRAM) {
        prompt_keys::program();
    } else {
        prompt_keys::run();
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[expect(clippy::unwrap_used, reason = "a failed step must end this harness")]
mod prompt_keys {
    use std::cell::Cell;
    use std::io::{Read as _, Write as _};
    use std::process::exit;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui_kit::prelude::*;
    use gpui_kit::{
        App, AsyncApp, ClipboardItem, Entity, Focusable as _, Pixels, Point, QuitMode, Window, WindowHandle,
        WindowOptions, div, point, px,
    };
    use ngterm_core::ghostty_config::{DEFAULTS, Loader};
    use ngterm_gpui::modal;
    use ngterm_gpui::terminal::{
        Spawn, Terminal, TerminalConfig, TerminalSpec, TerminalView, ViewRole, register_embedded_fonts,
    };
    use ngterm_term::{Pane, PaneCommand, PaneConfig};

    /// Far beyond each wait below.
    const HANG_LIMIT: Duration = Duration::from_secs(300);
    const DEADLINE: Duration = Duration::from_secs(20);
    /// Long enough for a key that waits to reach the program or the prompt.
    const SETTLE: Duration = Duration::from_millis(300);
    /// Long enough for the system to hide or show the window.
    const HIDDEN: Duration = Duration::from_secs(1);
    const ROUNDS: usize = 5;
    /// What the main thread is busy with and for how long. The input comes in the middle.
    const CASES: [(Work, Input, Duration); 8] = [
        (Work::Frame, Input::Enter, Duration::from_millis(50)),
        (Work::Frame, Input::Paste, Duration::from_millis(50)),
        (Work::Task, Input::Enter, Duration::from_millis(50)),
        (Work::Task, Input::Paste, Duration::from_millis(50)),
        (Work::Prompt, Input::Enter, Duration::from_millis(50)),
        (Work::Prompt, Input::Paste, Duration::from_millis(50)),
        (Work::Prompt, Input::Text, Duration::from_millis(50)),
        (Work::Prompt, Input::Click, Duration::from_millis(50)),
    ];

    /// The argument that makes this binary the program of the pane.
    pub const PROGRAM: &str = "--ask-for-the-clipboard";
    /// What makes the program ask.
    const ASK: u8 = b'g';
    const WRITE: &str = "\x1b]52;c;cHJvZ3JhbQ==\x07";
    const CONFIG: &str = "clipboard-write = ask\n\
                          keybind = ctrl+shift+v=paste_from_clipboard\n\
                          keybind = super+v=paste_from_clipboard\n";
    const FROM_PROGRAM: &str = "program";
    const FROM_USER: &str = "pp";

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Input {
        Enter,
        Paste,
        /// Text with no key of its own on Windows, as an on-screen keyboard sends it. A letter on macOS.
        Text,
        /// On each of [`allow_points`].
        Click,
    }

    impl Input {
        /// How the program shows it.
        fn shown(self) -> &'static str {
            match self {
                Self::Enter => "0d",
                Self::Paste => "7070",
                Self::Text => "71",
                Self::Click => "",
            }
        }
    }

    /// What keeps the main thread busy.
    #[derive(Clone, Copy, Debug)]
    enum Work {
        Frame,
        Task,
        /// The first frame of the prompt.
        Prompt,
    }

    /// Asks to write the clipboard at each [`ASK`], on a new line, and shows each other byte there.
    pub fn program() {
        raw_mode();
        let mut out = std::io::stdout();
        write!(out, "ready").unwrap();
        out.flush().unwrap();
        let mut byte = [0];
        while std::io::stdin().read_exact(&mut byte).is_ok() {
            if byte[0] == ASK {
                write!(out, "\r\n{WRITE}#").unwrap();
            } else {
                write!(out, "{:02x}", byte[0]).unwrap();
            }
            out.flush().unwrap();
        }
    }

    #[cfg(windows)]
    fn raw_mode() {
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_INPUT, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
        };
        const OUTPUT: u32 = 0x1 | 0x4 | 0x8; // processed, VT, no automatic CR
        for (handle, mode) in [
            (STD_INPUT_HANDLE, ENABLE_VIRTUAL_TERMINAL_INPUT),
            (STD_OUTPUT_HANDLE, OUTPUT),
        ] {
            // SAFETY: a plain call for a standard handle of the process.
            let handle = unsafe { GetStdHandle(handle) };
            // SAFETY: a plain call on that handle.
            assert_ne!(unsafe { SetConsoleMode(handle, mode) }, 0);
        }
    }

    #[cfg(target_os = "macos")]
    fn raw_mode() {
        let set = std::process::Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap();
        assert!(set.success());
    }

    #[cfg(windows)]
    fn press(input: Input) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
            MapVirtualKeyW, SendInput, VK_CONTROL, VK_RETURN, VK_SHIFT,
        };
        let chord: &[u16] = match input {
            Input::Enter => &[VK_RETURN],
            Input::Paste => &[VK_CONTROL, VK_SHIFT, 0x56],
            Input::Text => &[0],
            Input::Click => return,
        };
        let scan = |key: u16| {
            // SAFETY: a plain call with plain arguments.
            let code = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) };
            u16::try_from(code).unwrap()
        };
        let event = |key: u16, flags: u32| {
            let (scan, text) = match input {
                Input::Text => (u16::from(b'q'), KEYEVENTF_UNICODE),
                _ => (scan(key), 0),
            };
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        wScan: scan,
                        dwFlags: flags | text,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        };
        let events: Vec<INPUT> = chord
            .iter()
            .map(|key| event(*key, 0))
            .chain(chord.iter().rev().map(|key| event(*key, KEYEVENTF_KEYUP)))
            .collect();
        let count = u32::try_from(events.len()).unwrap();
        // SAFETY: a live array of `count` keyboard events.
        let sent = unsafe { SendInput(count, events.as_ptr(), i32::try_from(size_of::<INPUT>()).unwrap()) };
        assert_eq!(sent, count, "SendInput");
    }

    /// Gives `event` the time of now, as a key of a keyboard has the time of its press. A posted event gets its time
    /// only on its way to the app, which can be later than the prompt.
    #[cfg(target_os = "macos")]
    fn stamp(event: &objc2_core_graphics::CGEvent) {
        use objc2_app_kit::NSEvent;
        use objc2_core_graphics::CGEvent;
        use objc2_foundation::NSProcessInfo;
        // the unit of a Quartz time stamp depends on the processor
        const UNITS: u32 = 1_000_000_000;
        let seconds = || NSEvent::eventWithCGEvent(event).unwrap().timestamp();
        CGEvent::set_timestamp(Some(event), u64::from(UNITS));
        let unit = Duration::from_secs_f64(seconds() / f64::from(UNITS) * 1e6).as_nanos();
        let now = NSProcessInfo::processInfo().systemUptime();
        let units = Duration::from_secs_f64(now).as_nanos() * 1_000_000 / unit;
        CGEvent::set_timestamp(Some(event), u64::try_from(units).unwrap());
        assert!(
            (seconds() - now).abs() < 0.01,
            "the time {} of an event of {now}",
            seconds()
        );
    }

    #[cfg(target_os = "macos")]
    fn press(input: Input) {
        use objc2_core_graphics::{CGEvent, CGEventFlags};
        let (code, flags) = match input {
            Input::Enter => (36, CGEventFlags::empty()),
            Input::Paste => (9, CGEventFlags::MaskCommand),
            Input::Text => (12, CGEventFlags::empty()),
            Input::Click => return,
        };
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(None, code, down).unwrap();
            CGEvent::set_flags(Some(&event), flags);
            stamp(&event);
            CGEvent::post_to_pid(std::process::id().cast_signed(), Some(&event));
        }
    }

    /// Points in the column of the Allow button, from below the prompt up to its middle: the first one that meets the
    /// prompt is on the button.
    fn allow_points(window: &Window) -> Vec<Point<Pixels>> {
        const RIGHT_OF_THE_MIDDLE: f32 = 83.;
        let middle = window.viewport_size() / 2.;
        (0_u8..14)
            .rev()
            .map(|step| {
                point(
                    middle.width + px(RIGHT_OF_THE_MIDDLE),
                    middle.height + px(12.) * f32::from(step),
                )
            })
            .collect()
    }

    #[cfg(windows)]
    fn click(window: &Window, points: &[Point<Pixels>]) {
        use raw_window_handle::RawWindowHandle;
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let RawWindowHandle::Win32(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
            .unwrap()
            .as_raw()
        else {
            eprintln!("prompt_keys: no Win32 window");
            exit(1);
        };
        let handle = std::ptr::with_exposed_provenance_mut(handle.hwnd.get().cast_unsigned());
        let physical = |length: Pixels| pixels(f32::from(length) * window.scale_factor());
        // SendInput takes a place of the main screen in parts of 65536
        let part = |place: i32, screen| {
            // SAFETY: a plain call with a plain argument.
            let size = unsafe { GetSystemMetrics(screen) };
            (place * 65536 + size / 2) / size
        };
        let events: Vec<INPUT> = points
            .iter()
            .flat_map(|at| {
                let mut place = POINT {
                    x: physical(at.x),
                    y: physical(at.y),
                };
                // SAFETY: the live window and a live point.
                assert_ne!(unsafe { ClientToScreen(handle, &raw mut place) }, 0);
                [MOUSEEVENTF_MOVE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP].map(|flags| INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: part(place.x, SM_CXSCREEN),
                            dy: part(place.y, SM_CYSCREEN),
                            mouseData: 0,
                            dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                })
            })
            .collect();
        let count = u32::try_from(events.len()).unwrap();
        // SAFETY: a live array of `count` mouse events.
        let sent = unsafe { SendInput(count, events.as_ptr(), i32::try_from(size_of::<INPUT>()).unwrap()) };
        assert_eq!(sent, count, "SendInput");
    }

    #[cfg(windows)]
    #[expect(clippy::cast_possible_truncation, reason = "a place in a window")]
    fn pixels(length: f32) -> i32 {
        length.round() as i32
    }

    #[cfg(target_os = "macos")]
    fn click(window: &Window, points: &[Point<Pixels>]) {
        use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
        use objc2_foundation::{MainThreadMarker, NSPoint, NSProcessInfo};
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let number = app.keyWindow().unwrap().windowNumber();
        let height = window.viewport_size().height;
        for at in points {
            // from the bottom of the window
            let place = NSPoint::new(f32::from(at.x).into(), f32::from(height - at.y).into());
            for (kind, pressure) in [(NSEventType::LeftMouseDown, 1.), (NSEventType::LeftMouseUp, 0.)] {
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    kind,
                    place,
                    NSEventModifierFlags::empty(),
                    NSProcessInfo::processInfo().systemUptime(),
                    number,
                    None,
                    0,
                    1,
                    pressure,
                );
                app.postEvent_atStart(&event.unwrap(), false);
            }
        }
    }

    type User = Box<dyn FnOnce(&Window)>;

    struct Root {
        terminal: Entity<TerminalView>,
        /// When a prompt was first drawn in this round.
        drawn: Option<Instant>,
        /// What the user does during the first frame of the next prompt.
        in_prompt: Option<User>,
    }

    impl Render for Root {
        fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            if self.drawn.is_none() && modal::alert_open(window.window_handle(), cx) {
                if let Some(user) = self.in_prompt.take() {
                    user(window);
                }
                let root = cx.weak_entity();
                // after the draw; the draw for a key is presented only with the next frame
                window.defer(cx, move |_, cx| {
                    let _ = root.update(cx, |root, _| root.drawn = Some(Instant::now()));
                });
            }
            div()
                .size_full()
                .child(self.terminal.clone())
                .children(modal::alert_layer(window.window_handle(), cx))
        }
    }

    fn config() -> TerminalConfig {
        let mut loader = Loader::new(None);
        loader.load_text("ghostty-defaults.conf", DEFAULTS);
        loader.load_text("test.conf", CONFIG);
        TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config)
    }

    fn terminal(cx: &mut App) -> Entity<TerminalView> {
        let command = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("NGTERM_"))
            .fold(
                PaneCommand::new(std::env::current_exe().unwrap()).arg(PROGRAM),
                PaneCommand::env_remove,
            );
        let spawn: Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
        let spec = TerminalSpec {
            remote_host: None,
            token: "prompt-keys".to_owned(),
            live: false,
            font_size: None,
        };
        let terminal = cx.new(|cx| Terminal::new(spec, config(), spawn, cx));
        cx.new(|cx| TerminalView::new(&terminal, ViewRole::Owner, cx))
    }

    /// Makes the program ask while the main thread is busy, with `input` in the queue before the thread is free. The
    /// time of the input.
    fn ask_while_busy(pane: &Rc<Pane>, input: Input, busy: Duration) -> Instant {
        pane.write(&[ASK]).unwrap();
        press_while_busy(input, busy)
    }

    fn click_while_busy(window: &Window, busy: Duration) -> Instant {
        std::thread::sleep(busy / 2);
        let pressed = Instant::now();
        click(window, &allow_points(window));
        std::thread::sleep(busy / 2);
        pressed
    }

    fn press_while_busy(input: Input, busy: Duration) -> Instant {
        let user = std::thread::spawn(move || {
            std::thread::sleep(busy / 2);
            let pressed = Instant::now();
            press(input);
            pressed
        });
        std::thread::sleep(busy);
        user.join().unwrap()
    }

    struct Stage {
        window: WindowHandle<Root>,
        cx: AsyncApp,
    }

    #[derive(Debug, Default)]
    struct Count {
        rounds: usize,
        /// The input answered the prompt.
        allowed: usize,
        /// The input did not reach the program.
        lost: usize,
        /// A key after the prompt was on the screen did not answer it.
        deaf: usize,
    }

    impl Stage {
        async fn pause(&self, time: Duration) {
            self.cx.background_executor().timer(time).await;
        }

        fn pane(&mut self) -> Option<Rc<Pane>> {
            let update = |root: &mut Root, _: &mut Window, cx: &mut gpui_kit::Context<Root>| {
                root.terminal.read(cx).shared().pane()
            };
            self.window.update(&mut self.cx, update).unwrap()
        }

        /// The last line of the program.
        fn line(&mut self) -> String {
            let lines = self.pane().map(|pane| pane.frame().frame.lines()).unwrap_or_default();
            let last = lines.iter().map(|line| line.trim_end()).rfind(|line| !line.is_empty());
            last.unwrap_or_default().to_owned()
        }

        fn clipboard(&mut self) -> Option<String> {
            self.cx
                .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        }

        fn prompt_open(&mut self) -> bool {
            self.window
                .update(&mut self.cx, |_, window, cx| {
                    modal::alert_open(window.window_handle(), cx)
                })
                .unwrap()
        }

        fn drawn(&mut self) -> Option<Instant> {
            self.window.update(&mut self.cx, |root, _, _| root.drawn).unwrap()
        }

        fn forget_drawn(&mut self) {
            self.window
                .update(&mut self.cx, |root, _, _| root.drawn = None)
                .unwrap();
        }

        fn prompt_has_keyboard(&mut self) -> bool {
            self.window
                .update(&mut self.cx, |_, window, cx| {
                    modal::front_alert(window.window_handle(), cx)
                        .is_some_and(|alert| alert.read(cx).holds_keyboard(window, cx))
                })
                .unwrap()
        }

        async fn wait(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) -> Result<(), String> {
            let end = Instant::now() + DEADLINE;
            while !done(self) {
                if Instant::now() > end {
                    let (line, open, clipboard) = (self.line(), self.prompt_open(), self.clipboard());
                    let drawn = self.drawn().map(|at| at.elapsed());
                    return Err(format!(
                        "no {what}: line {line:?}, prompt {open}, drawn {drawn:?} ago, clipboard {clipboard:?}"
                    ));
                }
                self.pause(Duration::from_millis(10)).await;
            }
            Ok(())
        }

        fn deny(&mut self) {
            self.window
                .update(&mut self.cx, |_, window, cx| {
                    modal::answer_front_alert(window, "Deny", cx)
                })
                .unwrap();
        }

        fn active(&mut self) -> bool {
            self.window
                .update(&mut self.cx, |_, window, _| window.is_window_active())
                .unwrap()
        }

        async fn activate(&mut self) -> Result<(), String> {
            self.cx.update(|cx| cx.activate(true));
            self.window
                .update(&mut self.cx, |_, window, _| window.activate_window())
                .unwrap();
            self.wait("active window", Self::active).await
        }

        async fn focus_terminal(&mut self) -> Result<(), String> {
            self.activate().await?;
            self.window
                .update(&mut self.cx, |root, window, cx| {
                    window.focus(&root.terminal.read(cx).focus_handle(cx), cx);
                })
                .unwrap();
            self.pause(Duration::from_millis(100)).await;
            Ok(())
        }

        async fn round(&mut self, work: Work, input: Input, busy: Duration, count: &mut Count) -> Result<(), String> {
            self.focus_terminal().await?;
            self.cx
                .update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(FROM_USER.to_owned())));
            let pane = self.pane().ok_or("no pane")?;
            self.forget_drawn();
            let start = Instant::now();
            let asked = Rc::new(Cell::new(None));
            match work {
                Work::Task => asked.set(Some(ask_while_busy(&pane, input, busy))),
                Work::Frame => self
                    .window
                    .update(&mut self.cx, |_, window, _| {
                        let asked = Rc::clone(&asked);
                        window.on_next_frame(move |_, _| {
                            asked.set(Some(ask_while_busy(&pane, input, busy)));
                        });
                    })
                    .unwrap(),
                Work::Prompt => {
                    let asked = Rc::clone(&asked);
                    let user = move |window: &Window| {
                        asked.set(Some(match input {
                            Input::Click => click_while_busy(window, busy),
                            _ => press_while_busy(input, busy),
                        }));
                    };
                    self.window
                        .update(&mut self.cx, |root, _, _| root.in_prompt = Some(Box::new(user)))
                        .unwrap();
                    pane.write(&[ASK]).unwrap();
                }
            }
            self.wait("frame", |_| asked.get().is_some()).await?;
            let answered = |stage: &mut Self| stage.clipboard().as_deref() == Some(FROM_PROGRAM);
            self.wait("request", |stage| stage.prompt_open() || answered(stage))
                .await?;
            self.wait("prompt with the keyboard", |stage| {
                stage.prompt_has_keyboard() || answered(stage)
            })
            .await?;
            let keyboard = Instant::now();
            self.pause(SETTLE).await;
            count.rounds += 1;
            if answered(self) {
                count.allowed += 1;
            } else {
                let after = |at: Option<Instant>| at.map(|at| at.duration_since(start));
                println!(
                    "prompt_keys: {input:?} at {:?}, prompt drawn at {:?}, keyboard at {:?}, answer at {:?}",
                    after(asked.get()),
                    after(self.drawn()),
                    after(Some(keyboard)),
                    start.elapsed()
                );
                if input == Input::Click {
                    self.click_allow().await;
                } else {
                    press(Input::Enter);
                }
                if self.wait("answer", answered).await.is_err() {
                    count.deaf += 1;
                    self.deny();
                }
            }
            // the terminal shows no more output of the program until the prompt has its answer
            self.pause(SETTLE).await;
            let line = self.line();
            if line != format!("#{}", input.shown()) {
                count.lost += 1;
                println!("prompt_keys: {input:?} did not reach the program: {line:?}");
            }
            Ok(())
        }

        /// Clicks until the prompt closes: a later click would change the selection in the terminal.
        async fn click_allow(&mut self) {
            let points = self
                .window
                .update(&mut self.cx, |_, window, _| allow_points(window))
                .unwrap();
            for at in points {
                if !self.prompt_open() {
                    return;
                }
                self.window
                    .update(&mut self.cx, |_, window, _| click(window, &[at]))
                    .unwrap();
                self.pause(Duration::from_millis(100)).await;
            }
        }

        fn hide(&mut self) {
            if cfg!(windows) {
                self.window
                    .update(&mut self.cx, |_, window, _| window.minimize_window())
                    .unwrap();
            } else {
                self.cx.update(|cx| cx.hide());
            }
        }

        /// A prompt that opens while the window is hidden takes a key after the window is shown.
        async fn hidden(&mut self) -> Result<(), String> {
            self.focus_terminal().await?;
            self.cx
                .update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(FROM_USER.to_owned())));
            self.hide();
            self.forget_drawn();
            self.pause(HIDDEN).await;
            self.pane().ok_or("no pane")?.write(&[ASK]).unwrap();
            self.wait("request of a hidden window", Self::prompt_open).await?;
            self.pause(HIDDEN).await;
            if self.active() || self.prompt_has_keyboard() {
                return Err("the window is not hidden, or its prompt has the keyboard".to_owned());
            }
            self.activate().await?;
            self.wait(
                "prompt with the keyboard after the window was hidden",
                Self::prompt_has_keyboard,
            )
            .await?;
            self.pause(SETTLE).await;
            press(Input::Enter);
            self.wait("answer after the window was hidden", |stage| {
                stage.clipboard().as_deref() == Some(FROM_PROGRAM)
            })
            .await
        }

        /// The program gets `input` while nothing asks.
        async fn plain(&mut self, input: Input) -> Result<(), String> {
            self.focus_terminal().await?;
            self.cx
                .update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(FROM_USER.to_owned())));
            press(input);
            self.wait("plain input", |stage| stage.line().ends_with(input.shown()))
                .await
        }
    }

    async fn checks(stage: &mut Stage) -> Result<(), String> {
        stage.wait("program", |stage| stage.line() == "ready").await?;
        for input in [Input::Enter, Input::Paste, Input::Text] {
            stage.plain(input).await?;
        }
        let mut failed = false;
        for (work, input, busy) in CASES {
            let mut count = Count::default();
            for _ in 0..ROUNDS {
                stage.round(work, input, busy, &mut count).await?;
            }
            println!("prompt_keys: {work:?} {input:?} {busy:?}: {count:?}");
            failed |= count.allowed + count.lost + count.deaf > 0;
        }
        stage.hidden().await?;
        if failed {
            return Err("an input before the prompt was on the screen answered it or got lost".to_owned());
        }
        Ok(())
    }

    pub fn run() {
        std::thread::spawn(|| {
            std::thread::sleep(HANG_LIMIT);
            eprintln!("prompt_keys: the run hung");
            exit(1);
        });
        gpui_kit::application().with_quit_mode(QuitMode::Explicit).run(|cx| {
            gpui_kit::init(cx);
            register_embedded_fonts(cx.text_system());
            ngterm_gpui::keymap_dispatch::init(cx);
            let terminal = terminal(cx);
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| Root {
                        terminal,
                        drawn: None,
                        in_prompt: None,
                    })
                })
                .unwrap();
            cx.activate(true);
            cx.spawn(async move |cx| {
                let mut stage = Stage { window, cx: cx.clone() };
                match checks(&mut stage).await {
                    Ok(()) => println!("prompt_keys: ok"),
                    Err(failure) => {
                        eprintln!("prompt_keys: {failure}");
                        exit(1);
                    }
                }
                exit(0);
            })
            .detach();
        });
    }
}
