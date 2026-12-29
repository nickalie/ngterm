//! What a program on a Windows origin gets from a viewer. The input passes the console host in front of the attach
//! client, the client and the console host of the session. The way to the client is the pane's own pseudoconsole, and,
//! where [`SSH`] names a command line, the sshd of this machine too: with ssh in a pseudoconsole (a Windows desktop)
//! and with ssh on pipes (a Unix desktop or a phone).
use super::*;
use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};
use ngterm_term::KeyInput;

/// The variable that has the ssh command line to this machine, its words separated by `|`.
const SSH: &str = "NGTERM_TEST_SSH";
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

/// A pane whose session on the origin runs [`key_log::key_probe`].
struct Viewer {
    pane: Pane,
    log: std::path::PathBuf,
    // dropped after the pane
    _live: Live,
}

impl Viewer {
    fn new(way: Way) -> TestResult<Self> {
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
        let argv = way.command(&attach_file(&live, &configuration, "attach-bridge", Some(bridge))?);
        let pane = if way == Way::PipedSsh {
            piped(&argv, &config)?
        } else {
            in_a_console(&live, &argv, &config)?
        };
        Self::on(live, pane)
    }

    /// `ngterm-session attach` in a console, without a viewer's bridge.
    fn plain() -> TestResult<Self> {
        let live = Live::new()?;
        let configuration = live.configuration()?;
        let argv = Way::NoSsh.command(&attach_file(&live, &configuration, "attach", None)?);
        let pane = in_a_console(&live, &argv, &PaneConfig::new(SIZE))?;
        Self::on(live, pane)
    }

    fn on(live: Live, pane: Pane) -> TestResult<Self> {
        wait_frame(&pane, prompt_painted);
        let log = live.home.path().join("keys");
        let program = format!(
            "$env:{}='{}'; $env:{}='0'; & '{}' --ignored --exact {} --nocapture\r",
            key_log::LOG,
            log.display(),
            key_log::MODE,
            std::env::current_exe()?.display(),
            key_log::PROBE
        );
        pane.write(program.as_bytes())?;
        let viewer = Self { pane, log, _live: live };
        key_log::wait(
            "the probe",
            || viewer.records(0).join("\n"),
            |log| log.starts_with("ready"),
        );
        // the release of the Enter above, too
        viewer.text_of(|_| Ok(()))?;
        Ok(viewer)
    }

    fn records(&self, skipped: usize) -> Vec<String> {
        key_log::lines(&self.log).split_off(skipped)
    }

    /// The text that the program gets for what `send` sends, up to an [`END`] typed after it.
    fn text_of(&self, send: impl FnOnce(&Pane) -> TestResult) -> TestResult<String> {
        let before = self.records(0).len();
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
    let words = [
        live.runtime.executable.display().to_string(),
        command.to_owned(),
        attach.session,
    ];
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
