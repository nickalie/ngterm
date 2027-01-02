//! The keys that wait for the app while a program asks for the clipboard, in a real window: the user made them before
//! the prompt was on the screen, thus they go to the program and never answer it. A key after that answers the prompt.
//! The keys come through the system's own queue, and the main thread is busy while they arrive. It runs without a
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
    use gpui_kit::{App, AsyncApp, ClipboardItem, Entity, Focusable as _, QuitMode, WindowHandle, WindowOptions, div};
    use ngterm_core::ghostty_config::{DEFAULTS, Loader};
    use ngterm_gpui::modal;
    use ngterm_gpui::terminal::{
        Spawn, Terminal, TerminalConfig, TerminalSpec, TerminalView, ViewRole, register_embedded_fonts,
    };
    use ngterm_term::{Pane, PaneCommand, PaneConfig};

    /// Far beyond each wait below.
    const HANG_LIMIT: Duration = Duration::from_secs(1200);
    const DEADLINE: Duration = Duration::from_secs(if cfg!(windows) { 20 } else { 6 });
    /// Long enough for a key that waits to reach the program or the prompt.
    const SETTLE: Duration = Duration::from_millis(300);
    /// Long enough for the system to hide or show the window.
    const HIDDEN: Duration = Duration::from_secs(1);
    const ROUNDS: usize = 10;
    /// What the main thread is busy with and for how long. The input comes in the middle.
    const CASES: [(Work, Input, Duration); 12] = [
        (Work::Frame, Input::Enter, Duration::from_millis(10)),
        (Work::Frame, Input::Enter, Duration::from_millis(50)),
        (Work::Frame, Input::Enter, Duration::from_millis(200)),
        (Work::Frame, Input::Paste, Duration::from_millis(10)),
        (Work::Frame, Input::Paste, Duration::from_millis(50)),
        (Work::Frame, Input::Paste, Duration::from_millis(200)),
        (Work::Task, Input::Enter, Duration::from_millis(10)),
        (Work::Task, Input::Enter, Duration::from_millis(50)),
        (Work::Task, Input::Enter, Duration::from_millis(200)),
        (Work::Task, Input::Paste, Duration::from_millis(10)),
        (Work::Task, Input::Paste, Duration::from_millis(50)),
        (Work::Task, Input::Paste, Duration::from_millis(200)),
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
    }

    impl Input {
        /// How the program shows it.
        fn shown(self) -> &'static str {
            match self {
                Self::Enter => "0d",
                Self::Paste => "7070",
            }
        }
    }

    /// What keeps the main thread busy.
    #[derive(Clone, Copy, Debug)]
    enum Work {
        Frame,
        Task,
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
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
            VK_CONTROL, VK_RETURN, VK_SHIFT,
        };
        let chord: &[u16] = match input {
            Input::Enter => &[VK_RETURN],
            Input::Paste => &[VK_CONTROL, VK_SHIFT, 0x56],
        };
        let scan = |key: u16| {
            // SAFETY: a plain call with plain arguments.
            let code = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) };
            u16::try_from(code).unwrap()
        };
        let event = |key: u16, flags: u32| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    wScan: scan(key),
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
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
        };
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(None, code, down).unwrap();
            CGEvent::set_flags(Some(&event), flags);
            stamp(&event);
            CGEvent::post_to_pid(std::process::id().cast_signed(), Some(&event));
        }
    }

    struct Root(Entity<TerminalView>);

    impl Render for Root {
        fn render(&mut self, window: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.0.clone())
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

    /// Makes the program ask while the main thread is busy, with `input` in the queue before the thread is free.
    fn ask_while_busy(pane: &Rc<Pane>, input: Input, busy: Duration) {
        pane.write(&[ASK]).unwrap();
        let user = std::thread::spawn(move || {
            std::thread::sleep(busy / 2);
            press(input);
        });
        std::thread::sleep(busy);
        user.join().unwrap();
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
            let update = |root: &mut Root, _: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Root>| {
                root.0.read(cx).shared().pane()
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

        async fn wait(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) -> Result<(), String> {
            let end = Instant::now() + DEADLINE;
            while !done(self) {
                if Instant::now() > end {
                    let (line, open, clipboard) = (self.line(), self.prompt_open(), self.clipboard());
                    return Err(format!(
                        "no {what}: line {line:?}, prompt {open}, clipboard {clipboard:?}"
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

        async fn activate(&mut self) -> Result<(), String> {
            self.cx.update(|cx| cx.activate(true));
            self.window
                .update(&mut self.cx, |_, window, _| window.activate_window())
                .unwrap();
            self.wait("active window", |stage| {
                stage
                    .window
                    .update(&mut stage.cx, |_, window, _| window.is_window_active())
                    .unwrap()
            })
            .await
        }

        async fn focus_terminal(&mut self) -> Result<(), String> {
            self.activate().await?;
            self.window
                .update(&mut self.cx, |root, window, cx| {
                    window.focus(&root.0.read(cx).focus_handle(cx), cx);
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
            let asked = Rc::new(Cell::new(false));
            match work {
                Work::Task => {
                    ask_while_busy(&pane, input, busy);
                    asked.set(true);
                }
                Work::Frame => self
                    .window
                    .update(&mut self.cx, |_, window, _| {
                        let asked = Rc::clone(&asked);
                        window.on_next_frame(move |_, _| {
                            ask_while_busy(&pane, input, busy);
                            asked.set(true);
                        });
                    })
                    .unwrap(),
            }
            self.wait("frame", |_| asked.get()).await?;
            let answered = |stage: &mut Self| stage.clipboard().as_deref() == Some(FROM_PROGRAM);
            self.wait("request", |stage| stage.prompt_open() || answered(stage))
                .await?;
            self.pause(SETTLE).await;
            count.rounds += 1;
            if answered(self) {
                count.allowed += 1;
            } else {
                press(Input::Enter);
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
            self.pause(HIDDEN).await;
            self.pane().ok_or("no pane")?.write(&[ASK]).unwrap();
            self.wait("request of a hidden window", Self::prompt_open).await?;
            self.pause(HIDDEN).await;
            self.activate().await?;
            self.pause(HIDDEN).await;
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
        for input in [Input::Enter, Input::Paste] {
            if let Err(failure) = stage.plain(input).await {
                println!("prompt_keys: {failure}");
            }
        }
        let mut stalled = 0;
        let mut failed = false;
        for (work, input, busy) in CASES.into_iter().filter(|(_, _, busy)| cfg!(windows) || *busy == Duration::from_millis(50)) {
            let mut count = Count::default();
            for _ in 0..ROUNDS {
                if let Err(failure) = stage.round(work, input, busy, &mut count).await {
                    stalled += 1;
                    let state = stage.cx.update(|cx| cx.debug_state().to_string());
                    println!("prompt_keys: stalled {work:?} {input:?} {busy:?}: {failure}");
                    if stalled == 1 {
                        println!("prompt_keys: state {state}");
                    }
                    let shot = format!("prompt-keys-{stalled}.png");
                    let _ = std::process::Command::new("screencapture").args(["-x", &shot]).status();
                    if stalled > 20 {
                        return Err(failure);
                    }
                }
            }
            println!("prompt_keys: {work:?} {input:?} {busy:?}: {count:?}");
            failed |= count.allowed + count.lost + count.deaf > 0;
        }
        match stage.hidden().await {
            Ok(()) => println!("prompt_keys: hidden: ok"),
            Err(failure) => {
                println!("prompt_keys: hidden: {failure}");
                failed = true;
            }
        }
        if failed {
            return Err("an input before the prompt was on the screen did not go to the program".to_owned());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn log_keys() {
        use objc2_app_kit::{NSEvent, NSEventMask};
        let block = block2::RcBlock::new(|event: std::ptr::NonNull<NSEvent>| {
            let time = unsafe { event.as_ref() }.timestamp();
            let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
            println!("prompt_keys: key of {time:.3} taken at {now:.3}");
            event.as_ptr()
        });
        let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) };
        std::mem::forget(monitor);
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
            #[cfg(target_os = "macos")]
            log_keys();
            ngterm_gpui::keymap_dispatch::init(cx);
            let terminal = terminal(cx);
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| Root(terminal)))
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
