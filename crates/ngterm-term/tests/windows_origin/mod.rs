//! What a program on a Windows origin gets from a viewer. The input passes the console host in front of the attach
//! client, the client and the console host of the session. The way to the client is the pane's own pseudoconsole, and,
//! where [`SSH`] names a command line, the sshd of this machine too: with ssh in a pseudoconsole (a Windows desktop)
//! and with ssh on pipes (a Unix desktop or a phone).
use super::*;
use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};
use ngterm_term::KeyInput;

/// The variable that has the ssh command line to this machine, its words separated by `|`.
const SSH: &str = "NGTERM_TEST_SSH";
/// The variable that names an `ngterm-session` of a version from 0.2.11 to 0.2.18, whose attach client reads envelopes
/// as an APC but not as text.
const APC_CLIENT: &str = "NGTERM_TEST_APC_CLIENT";
/// The character that ends what a test sends; no `~`, which ssh holds after a line end.
const END: char = '#';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    NoSsh,
    SshInAConsole,
    PipedSsh,
}

impl Way {
    /// The ways that this machine has.
    fn all() -> Vec<Self> {
        if std::env::var_os(SSH).is_some() {
            vec![Self::NoSsh, Self::SshInAConsole, Self::PipedSsh]
        } else {
            vec![Self::NoSsh]
        }
    }

    /// How many of `count` envelopes go into the console of the pane as key presses.
    fn presses(self, count: u64) -> u64 {
        if self != Self::PipedSsh && windows_build() >= 26100 {
            count
        } else {
            0
        }
    }

    /// The command line that runs the command file `file` on the origin.
    fn command(self, file: &Path) -> Vec<String> {
        let file = file.display().to_string();
        if self == Self::NoSsh {
            return ["cmd.exe", "/d", "/c", &file].map(str::to_owned).to_vec();
        }
        let ssh = std::env::var(SSH).unwrap_or_default();
        ssh.split('|').map(str::to_owned).chain([file]).collect()
    }
}

/// The build of this Windows, from what `ver` prints: `Microsoft Windows [Version 10.0.26100.1]`.
fn windows_build() -> u32 {
    let ver = std::process::Command::new("cmd.exe").args(["/d", "/c", "ver"]).output();
    let text = ver.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    let text = text.unwrap_or_default();
    let build = text.split('.').nth(2).and_then(|build| build.parse().ok());
    assert!(build.is_some(), "no build in {text:?}");
    build.unwrap_or_default()
}

/// A pane whose session on the origin runs [`key_log::key_probe`].
struct Viewer {
    pane: Pane,
    log: std::path::PathBuf,
    // dropped after the pane
    _live: Live,
}

impl Viewer {
    fn new(way: Way) -> TestResult<Self> {
        Self::starting(way, None, "")?.ready()
    }

    /// A viewer whose shell runs `before` in the line that starts the program, and whose attach client is `client`, if
    /// not this build's. The program may not run yet.
    fn starting(way: Way, client: Option<&Path>, before: &str) -> TestResult<Self> {
        let live = Live::new()?;
        let lead = LeadAttachment::new(true);
        let configuration = live.configuration_with(Some(lead.clone()))?;
        let mut config = PaneConfig::new(SIZE);
        // as the frontends set them for an attach to a Windows origin
        config.legacy_keys = true;
        config.attach_bridge = Some(lead.nonce.clone());
        config.native_win32_keys = false;
        config.bridge_osc_input = way == Way::PipedSsh;
        config.win32_input = way != Way::PipedSsh;
        let bridge = (
            ngterm_core::attach_bridge::VARIABLE,
            ngterm_core::attach_bridge::variable(&lead.nonce),
        );
        let client = client.unwrap_or(&live.runtime.executable);
        let argv = way.command(&attach_file(
            &live,
            client,
            &configuration,
            "attach-bridge",
            Some(bridge),
        )?);
        let pane = if way == Way::PipedSsh {
            piped(&argv, &config)?
        } else {
            in_a_console(&live, &argv, &config)?
        };
        Self::on(live, pane, before)
    }

    /// The viewer when its program runs. Nothing but the program's own line was typed until then, which the console keeps
    /// for the program.
    fn ready(self) -> TestResult<Self> {
        key_log::wait(
            "the probe",
            || self.records(0).join("\n"),
            |log| log.starts_with("ready"),
        );
        let typed = self.text_since(0, |_| Ok(()))?;
        let head: String = typed.chars().take(80).collect();
        assert_eq!((typed.chars().count(), head), (0, String::new()));
        Ok(self)
    }

    /// `ngterm-session attach` in a console, without a viewer's bridge.
    fn plain() -> TestResult<Self> {
        let live = Live::new()?;
        let configuration = live.configuration()?;
        let argv = Way::NoSsh.command(&attach_file(
            &live,
            &live.runtime.executable,
            &configuration,
            "attach",
            None,
        )?);
        let pane = in_a_console(&live, &argv, &PaneConfig::new(SIZE))?;
        Self::on(live, pane, "")?.ready()
    }

    fn on(live: Live, pane: Pane, before: &str) -> TestResult<Self> {
        wait_frame(&pane, prompt_painted);
        let log = live.home.path().join("keys");
        let program = format!(
            "{before}$env:{}='{}'; $env:{}='0'; & '{}' --ignored --exact {} --nocapture\r",
            key_log::LOG,
            log.display(),
            key_log::MODE,
            std::env::current_exe()?.display(),
            key_log::PROBE
        );
        pane.write(program.as_bytes())?;
        Ok(Self { pane, log, _live: live })
    }

    fn records(&self, skipped: usize) -> Vec<String> {
        key_log::lines(&self.log).split_off(skipped)
    }

    /// The text that the program gets for what `send` sends, up to an [`END`] typed after it.
    fn text_of(&self, send: impl FnOnce(&Pane) -> TestResult) -> TestResult<String> {
        self.text_since(self.records(0).len(), send)
    }

    /// What the program gets for a paste of `text`, and how long that took.
    fn pasted(&self, text: &str) -> TestResult<(String, Duration)> {
        let start = Instant::now();
        let got = self.text_of(|pane| {
            assert_eq!(paste(pane, text), Ok(ngterm_term::Paste::Written));
            Ok(())
        })?;
        Ok((got, start.elapsed()))
    }

    /// [`Viewer::text_of`] with the text after the first `before` records.
    fn text_since(&self, before: usize, send: impl FnOnce(&Pane) -> TestResult) -> TestResult<String> {
        send(&self.pane)?;
        self.pane.type_text(&END.to_string())?;
        let deadline = Instant::now() + PATIENCE;
        loop {
            let mut text = text(&self.records(before));
            if text.ends_with(END) {
                text.pop();
                return Ok(text);
            }
            let came = text.chars().count();
            assert!(Instant::now() < deadline, "no end after {came} characters");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The text of `records`: a console gives a character on a press, or on a release of Alt if no key types it.
fn text(records: &[String]) -> String {
    let units: Vec<u16> = records
        .iter()
        .filter_map(|record| {
            let mut fields = record.split(' ');
            let (down, key, unit) = (fields.next()?, fields.next()?, fields.next()?.parse().ok()?);
            (unit != 0 && (down == "1" || key == "18")).then_some(unit)
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Runs `case` in each way that this machine has, all at the same time.
fn each_way(case: impl Fn(Way) -> TestResult + Sync) {
    std::thread::scope(|scope| {
        for way in Way::all() {
            let case = &case;
            scope.spawn(move || {
                let done = case(way).map_err(|error| error.to_string());
                assert_eq!(done, Ok(()), "{way:?}");
            });
        }
    });
}

/// A command file that runs the attach client `command` for `configuration`, as ssh carries no environment.
fn attach_file(
    live: &Live,
    client: &Path,
    configuration: &Configuration,
    command: &str,
    variable: Option<(&str, String)>,
) -> TestResult<std::path::PathBuf> {
    let attach = live_attach(configuration, None, None, &[] as &[&str]);
    let mut lines = vec!["@echo off".to_owned()];
    lines.extend(
        configuration
            .environment
            .iter()
            .map(|(key, value)| format!("set \"{key}={value}\"")),
    );
    lines.push(format!("set \"HOME={}\"", live.home.path().display()));
    lines.extend(variable.map(|(key, value)| format!("set \"{key}={value}\"")));
    let words = [client.display().to_string(), command.to_owned(), attach.session];
    let quoted: Vec<String> = words
        .iter()
        .chain(&attach.argv)
        .map(|word| format!("\"{word}\""))
        .collect();
    lines.push(quoted.join(" "));
    let path = live.home.path().join("attach.cmd");
    std::fs::write(&path, lines.join("\r\n") + "\r\n")?;
    Ok(path)
}

fn in_a_console(live: &Live, argv: &[String], config: &PaneConfig) -> TestResult<Pane> {
    let command = ngterm_term::PaneCommand::new(&argv[0])
        .args(&argv[1..])
        .cwd(live.home.path());
    let command = isolation()
        .into_iter()
        .fold(command, ngterm_term::PaneCommand::env_remove);
    Ok(Pane::spawn(&command, config)?)
}

/// A pane fed by the pipes of a process, as a viewer without a console has it.
fn piped(argv: &[String], config: &PaneConfig) -> TestResult<Pane> {
    use std::io::{Read as _, Write as _};
    let mut child = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let (pane, feed, out) = Pane::stream(config)?;
    let mut stdin = child.stdin.take().ok_or("no input")?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        while let Ok(read @ 1..) = stdout.read(&mut buffer) {
            feed.deliver(&buffer[..read]);
        }
    });
    std::thread::spawn(move || {
        while let Ok(outgoing) = out.next(None) {
            if let Some(ngterm_term::Outgoing::Bytes(bytes)) = outgoing
                && stdin.write_all(&bytes).and_then(|()| stdin.flush()).is_err()
            {
                break;
            }
        }
        let _ = child.kill();
    });
    Ok(pane)
}

#[test]
fn each_typed_character_of_a_viewer_reaches_the_program_once_and_in_order() {
    // no key types the symbols, on any layout: U+1F600 is two UTF-16 units, U+2764 U+FE0F two characters
    let typed = "a\u{1F600}b\u{2764}\u{FE0F}c\u{20AC}\u{E0B0}\u{E9}\u{65E5}\u{2014}\u{1F600}\u{1F600}z";
    each_way(|way| {
        let viewer = Viewer::new(way)?;
        let at_once = viewer.text_of(|pane| Ok(pane.type_text(typed).map(drop)?))?;
        assert_eq!(at_once, typed, "{way:?}");
        let one_by_one = viewer.text_of(|pane| {
            for character in typed.chars() {
                pane.type_text(&character.to_string())?;
            }
            Ok(())
        })?;
        assert_eq!(one_by_one, typed, "{way:?}");
        Ok(())
    });
}

#[test]
fn alt_and_digits_in_a_plain_attach_give_their_character_once() -> TestResult {
    let viewer = Viewer::plain()?;
    let digit = |key: u8, scan: u8| format!("\x1b[{key};{scan};0;1;2;1_\x1b[{key};{scan};0;0;2;1_");
    // 0128 on the keypad, as a terminal gives the keys of the user to its console host
    let digits = [digit(96, 82), digit(97, 79), digit(98, 80), digit(104, 72)].concat();
    let entry = format!("\x1b[18;56;0;1;2;1_{digits}\x1b[18;56;8364;0;0;1_");
    let text = viewer.text_of(|pane| Ok(pane.write(format!("a{entry}b\x1bx{entry}").as_bytes())?))?;
    assert_eq!(text, "a\u{20AC}bx\u{20AC}");
    Ok(())
}

#[test]
fn the_keys_of_a_viewer_keep_their_modifiers_and_their_place_in_the_text() {
    use ngterm_core::ghostty_config::binds::KeyAction;
    let key = |name: &str, mods, text| {
        KeyInput::press(PhysicalKey::new(name).unwrap_or(PhysicalKey::UNIDENTIFIED), mods, text)
    };
    // AltGr+Q of a German keyboard
    let at = KeyInput {
        consumed: Mods::CTRL | Mods::ALT,
        unshifted: Some('q'),
        ..key("key_q", Mods::CTRL | Mods::ALT, "@")
    };
    each_way(|way| {
        let viewer = Viewer::new(way)?;
        let before = viewer.records(0).len();
        let text = viewer.text_of(|pane| {
            let keys = [
                key("escape", Mods::empty(), ""),
                key("tab", Mods::SHIFT, ""),
                key("key_x", Mods::empty(), "x"),
                key("key_c", Mods::CTRL, "c"),
                at,
            ];
            for key in keys {
                for action in [KeyAction::Press, KeyAction::Release] {
                    pane.key(&KeyInput { action, ..key })?;
                }
                pane.type_text("\u{20AC}")?;
            }
            Ok(())
        })?;
        assert_eq!(text, "\x1b\u{20AC}\t\u{20AC}x\u{20AC}\x03\u{20AC}@\u{20AC}", "{way:?}");
        let records = viewer.records(before);
        for expected in [
            ["1 27 27 0", "0 27 27 0"],
            ["1 9 9 16", "0 9 9 16"],
            ["1 88 120 0", "0 88 120 0"],
            ["1 67 3 8", "0 67 3 8"],
            ["1 81 64 9", "0 81 0 9"],
        ] {
            let found = records.windows(2).any(|pair| pair == expected);
            assert!(found, "{way:?}: no {expected:?} in {records:?}");
        }
        Ok(())
    });
}

/// At most `size` bytes of numbers, each with `word`, so that a lost part shows its place.
fn numbered(size: usize, word: &str) -> String {
    let mut text = String::new();
    for number in 0.. {
        let next = format!("{number:07} {word} ");
        if text.len() + next.len() > size {
            break;
        }
        text.push_str(&next);
    }
    text
}

fn paste(pane: &Pane, text: &str) -> Result<ngterm_term::Paste, ngterm_term::PaneError> {
    let location = ngterm_term::ClipboardLocation::Standard;
    pane.paste(text, ngterm_term::PasteSource::Clipboard, location, false)
}

fn older_client() -> TestResult<std::path::PathBuf> {
    Ok(std::env::var_os(APC_CLIENT).ok_or(APC_CLIENT)?.into())
}

#[test]
#[ignore = "needs NGTERM_TEST_APC_CLIENT: an ngterm-session of a version from 0.2.11 to 0.2.18"]
fn a_paste_reaches_an_older_origin_whole_or_is_refused() -> TestResult {
    let older = older_client()?;
    each_way(|way| {
        let viewer = Viewer::starting(way, Some(&older), "")?.ready()?;
        for (size, outcome) in [
            (800, Ok(ngterm_term::Paste::Written)),
            (5 * 1024, Err(ngterm_term::PaneError::OlderOrigin)),
        ] {
            let pasted = numbered(size, "\u{E9}\u{1F600}");
            let got = viewer.text_of(|pane| {
                assert_eq!(paste(pane, &pasted), outcome);
                Ok(())
            })?;
            let expected = if outcome.is_ok() { pasted } else { String::new() };
            assert!(got == expected, "{way:?}, {size} bytes: {} came", got.len());
        }
        Ok(())
    });
    Ok(())
}

/// `size` characters of this crate's own source, on one line and without [`END`].
fn source_code(size: usize) -> TestResult<String> {
    let mut files: Vec<_> = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    files.retain(|path| path.extension().is_some_and(|extension| extension == "rs"));
    files.sort();
    let mut text = String::new();
    for file in files {
        text.push_str(&std::fs::read_to_string(file)?);
    }
    let line = text.chars().filter(|character| *character != '\r');
    let line = line.map(|character| {
        if matches!(character, '\n' | END) {
            ' '
        } else {
            character
        }
    });
    Ok(line.take(size).collect())
}

#[test]
fn a_paste_of_a_viewer_reaches_the_program_whole_and_the_next_key_after_it() {
    each_way(|way| {
        let viewer = Viewer::new(way)?;
        let mut texts = [1024, 5 * 1024, 200 * 1024]
            .map(|size| numbered(size, "\u{E9}\u{1F600}"))
            .to_vec();
        texts.push(source_code(200 * 1024)?);
        for pasted in texts {
            let size = pasted.len();
            let (got, took) = viewer.pasted(&pasted)?;
            println!("{way:?}: a paste of {size} bytes in {} ms", took.as_millis());
            let same = got
                .chars()
                .zip(pasted.chars())
                .take_while(|(got, sent)| got == sent)
                .count();
            let lengths = (got.chars().count(), pasted.chars().count());
            assert!(
                got == pasted,
                "{way:?}, {size} bytes: {lengths:?}, the same up to {same}"
            );
        }
        let stats = viewer.pane.stats();
        assert_eq!(
            (stats.bridged_pastes, stats.bridged_presses),
            (4, way.presses(4)),
            "{way:?}"
        );
        Ok(())
    });
}

#[test]
fn no_part_of_a_large_clipboard_reply_of_a_viewer_is_typed_and_the_next_request_is_answered() {
    each_way(|way| {
        // ssh in a console passes this in a small part of the 30 s that the origin waits, also without the presses
        let size = match way {
            Way::NoSsh => 40 * 1024,
            Way::SshInAConsole => 8 * 1024,
            Way::PipedSsh => 200 * 1024,
        };
        large_reply(way, None, size)
    });
}

#[test]
#[ignore = "needs NGTERM_TEST_APC_CLIENT: an ngterm-session of a version from 0.2.11 to 0.2.18"]
fn no_part_of_a_large_clipboard_reply_is_typed_at_an_older_origin() -> TestResult {
    let older = older_client()?;
    each_way(|way| large_reply(way, Some(&older), 200 * 1024));
    Ok(())
}

/// `size` characters of base64, which compress to three quarters at the best.
fn random_text(size: usize) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let characters = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        char::from(alphabet[usize::from(state.to_be_bytes()[0] >> 2)])
    });
    characters.take(size).collect()
}

/// The next clipboard read of the origin's program.
fn next_read(pane: &Pane) -> ngterm_term::ClipboardReadRequest {
    let mut reads = Vec::new();
    wait_events(pane, |events| {
        reads = events
            .iter()
            .filter_map(|event| match event {
                PaneEvent::ClipboardRead(read) => Some(read.clone()),
                _ => None,
            })
            .collect();
        !reads.is_empty()
    });
    reads.remove(0)
}

/// An older `client` gets an error in place of the data.
fn large_reply(way: Way, client: Option<&Path>, size: usize) -> TestResult {
    // the shell asks two times for the clipboard's text/plain, with the password "token"; its console host passes no read
    // of OSC 52
    let request = "5522;type=read:pw=dG9rZW4=:name=dGVzdA==;dGV4dC9wbGFpbg==";
    let ask = format!("[Console]::Write([char]27 + ']{request}' + [char]27 + '\\')");
    let viewer = Viewer::starting(way, client, &format!("{ask}; {ask}; "))?;
    let first = next_read(&viewer.pane);
    assert_eq!((first.can_remember, first.granted), (true, false), "{way:?}");
    let answer = ngterm_term::ClipboardAnswer::Data {
        contents: vec![ngterm_term::ClipboardContent {
            mime: "text/plain".to_owned(),
            data: random_text(size).into_bytes(),
        }],
        available: Vec::new(),
        remember: true,
    };
    viewer.pane.answer_clipboard_read(first.id, answer);
    // the origin keeps the permission of a reply that it took whole, and none if its wait for the reply ended
    let second = next_read(&viewer.pane);
    assert_eq!(second.granted, client.is_none(), "{way:?}");
    let stats = viewer.pane.stats();
    let sent = u64::from(client.is_none());
    assert_eq!(
        (stats.bridged_replies, stats.bridged_presses),
        (sent, way.presses(sent)),
        "{way:?}"
    );
    viewer
        .pane
        .answer_clipboard_read(second.id, ngterm_term::ClipboardAnswer::Denied);
    // the start of the program takes no time from the reply, and no part of the reply is typed
    viewer.ready()?;
    Ok(())
}
