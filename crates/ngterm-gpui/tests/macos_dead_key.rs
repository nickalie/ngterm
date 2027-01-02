//! An Option dead key pressed while no terminal has the keyboard, in a real window of GPUI: the input context of the
//! window takes it, and the accent must not come out in the terminal that gets the keyboard next. But a terminal that
//! shows a composition keeps what the context holds, until the focus leaves it. The keys come as Quartz events, as
//! those of the keyboard do. It runs without a harness because GPUI's macOS platform wants the main thread.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    dead_key::run();
}

#[cfg(target_os = "macos")]
#[expect(clippy::unwrap_used, reason = "a failed step must end this harness")]
mod dead_key {
    use std::process::exit;
    use std::time::{Duration, Instant};

    use gpui_kit::prelude::*;
    use gpui_kit::{
        AnyWindowHandle, App, AsyncApp, Entity, EntityInputHandler as _, FocusHandle, Focusable as _, QuitMode,
        WindowHandle, WindowOptions, div,
    };
    use ngterm_gpui::terminal::{
        Spawn, Terminal, TerminalConfig, TerminalSpec, TerminalView, ViewRole, register_embedded_fonts,
    };
    use ngterm_term::{Pane, PaneCommand, PaneConfig};
    use objc2_core_graphics::{CGEvent, CGEventFlags};

    /// Far beyond each wait below.
    const HANG_LIMIT: Duration = Duration::from_secs(90);
    const DEADLINE: Duration = Duration::from_secs(20);

    /// What reaches the program is printed visibly, and the tty echoes nothing itself.
    const ECHO: &str = "stty -echo -icanon; printf 'ready\\r\\n'; exec cat -v";

    /// The key codes of the U.S. layout.
    const E: u16 = 14;
    const X: u16 = 7;
    const BACKSPACE: u16 = 51;
    const ESCAPE: u16 = 53;
    const NONE: CGEventFlags = CGEventFlags::empty();

    /// `cat -v` prints each byte of it as it is, in each locale.
    const COMPOSED: &str = "人";

    struct Root {
        terminals: [Entity<TerminalView>; 2],
        /// An element that takes the keyboard and no text.
        elsewhere: FocusHandle,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            let halves = self
                .terminals
                .iter()
                .map(|view| div().flex_1().h_full().child(view.clone()));
            div().size_full().flex().track_focus(&self.elsewhere).children(halves)
        }
    }

    fn terminal(token: &str, cx: &mut App) -> Entity<TerminalView> {
        let mut command = PaneCommand::new("/bin/sh").arg("-c").arg(ECHO);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("NGTERM_") {
                command = command.env_remove(key);
            }
        }
        let spawn: Spawn = Box::new(move |config: PaneConfig| Pane::spawn(&command, &config));
        let spec = TerminalSpec {
            remote_host: None,
            token: token.to_owned(),
            live: false,
            font_size: None,
        };
        let terminal = cx.new(|cx| Terminal::new(spec, TerminalConfig::default(), spawn, cx));
        cx.new(|cx| TerminalView::new(&terminal, ViewRole::Owner, cx))
    }

    struct Stage {
        window: WindowHandle<Root>,
        cx: AsyncApp,
    }

    impl Stage {
        async fn pause(&self, time: Duration) {
            self.cx.background_executor().timer(time).await;
        }

        async fn focus(&mut self, terminal: Option<usize>) {
            self.window
                .update(&mut self.cx, |root, window, cx| {
                    let focus = match terminal {
                        Some(index) => root.terminals[index].read(cx).focus_handle(cx),
                        None => root.elsewhere.clone(),
                    };
                    window.focus(&focus, cx);
                })
                .unwrap();
            self.draw();
            self.pause(Duration::from_millis(300)).await;
        }

        /// Draws the frame that tells the views of a change of the focus. On a CI runner, the display can ask for it many
        /// seconds late.
        fn draw(&mut self) {
            AnyWindowHandle::from(self.window)
                .update(&mut self.cx, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
        }

        fn text(&mut self, terminal: usize) -> String {
            let view = self
                .window
                .update(&mut self.cx, |root, _, _| root.terminals[terminal].clone())
                .unwrap();
            self.cx.update(|cx| {
                let pane = view.read(cx).shared().pane();
                pane.map_or_else(String::new, |pane| {
                    pane.frame().frame.lines().join("\n").trim_end().to_owned()
                })
            })
        }

        /// Focuses `terminal` while it shows a composition.
        async fn focus_composing(&mut self, terminal: usize) {
            self.window
                .update(&mut self.cx, |root, window, cx| {
                    root.terminals[terminal].update(cx, |view, cx| {
                        view.replace_and_mark_text_in_range(None, COMPOSED, None, window, cx);
                        window.focus(&view.focus_handle(cx), cx);
                    });
                })
                .unwrap();
            self.draw();
            self.pause(Duration::from_millis(300)).await;
        }

        async fn wait_text(&mut self, terminal: usize, wanted: &str) -> Result<(), String> {
            self.wait(terminal, wanted, |text| text == wanted).await
        }

        async fn wait(&mut self, terminal: usize, wanted: &str, shows: impl Fn(&str) -> bool) -> Result<(), String> {
            let end = Instant::now() + DEADLINE;
            loop {
                let text = self.text(terminal);
                if shows(&text) {
                    return Ok(());
                }
                if Instant::now() > end {
                    return Err(format!("terminal {terminal} shows {text:?}, want {wanted:?}"));
                }
                self.pause(Duration::from_millis(20)).await;
            }
        }
    }

    /// Presses and releases a key as a Quartz event of this process. `AppKit` keeps a dead key from such an event; one
    /// built as an `NSEvent` loses it.
    fn press(code: u16, flags: CGEventFlags) {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(None, code, down).unwrap();
            CGEvent::set_flags(Some(&event), flags);
            CGEvent::post_to_pid(std::process::id().cast_signed(), Some(&event));
        }
    }

    /// Leaves an accent in the input context, with no terminal in focus.
    async fn leave_accent(stage: &mut Stage) {
        stage.focus(None).await;
        press(E, CGEventFlags::MaskAlternate);
        stage.pause(Duration::from_millis(300)).await;
    }

    async fn focus_checks(stage: &mut Stage) -> Result<(), String> {
        for terminal in [0, 1] {
            stage.wait_text(terminal, "ready").await?;
        }
        for (terminal, key, typed) in [(1, BACKSPACE, "^?"), (0, ESCAPE, "^[")] {
            leave_accent(stage).await;
            stage.focus(Some(terminal)).await;
            press(X, NONE);
            stage.wait_text(terminal, "ready\nx").await?;
            press(key, NONE);
            press(E, NONE);
            stage.wait_text(terminal, &format!("ready\nx{typed}e")).await?;
        }
        stage.wait_text(1, "ready\nx^?e").await
    }

    async fn composing_checks(stage: &mut Stage) -> Result<(), String> {
        leave_accent(stage).await;
        stage.focus_composing(1).await;
        press(X, NONE);
        press(BACKSPACE, NONE);
        stage.wait(1, "an accent", |text| text.contains('´')).await?;
        // a terminal that loses the focus while it composes types its text and takes the accent out of the context
        leave_accent(stage).await;
        stage.focus_composing(0).await;
        stage.focus(None).await;
        stage
            .wait(0, "the composed text", |text| text.contains(COMPOSED))
            .await?;
        stage.focus_composing(0).await;
        press(X, NONE);
        press(BACKSPACE, NONE);
        stage.wait(0, "x^? at the end", |text| text.ends_with("x^?")).await?;
        let text = stage.text(0);
        if text.contains('´') {
            return Err(format!("terminal 0 shows {text:?}, want no accent"));
        }
        Ok(())
    }

    async fn checks(stage: &mut Stage) -> Result<(), String> {
        focus_checks(stage).await?;
        composing_checks(stage).await
    }

    pub fn run() {
        std::thread::spawn(|| {
            std::thread::sleep(HANG_LIMIT);
            eprintln!("macos_dead_key: the run hung");
            exit(1);
        });
        gpui_kit::application().with_quit_mode(QuitMode::Explicit).run(|cx| {
            gpui_kit::init(cx);
            register_embedded_fonts(cx.text_system());
            let terminals = [terminal("first", cx), terminal("second", cx)];
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| Root {
                        terminals,
                        elsewhere: cx.focus_handle(),
                    })
                })
                .unwrap();
            cx.activate(true);
            cx.spawn(async move |cx| {
                let mut stage = Stage { window, cx: cx.clone() };
                match checks(&mut stage).await {
                    Ok(()) => println!("macos_dead_key: ok"),
                    Err(failure) => {
                        eprintln!("macos_dead_key: {failure}");
                        exit(1);
                    }
                }
                exit(0);
            })
            .detach();
        });
    }
}
