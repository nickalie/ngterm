//! The keys of a Windows keyboard behind the pseudoconsole ([`ngterm_term::PaneConfig::win32_input`]): a program that
//! reads key records gets each key with its modifiers and its release, and a program that reads virtual terminal input
//! gets the bytes of the key. The first one is this test binary itself ([`key_log::key_probe`]).
#![cfg(all(windows, feature = "local"))]

mod key_log;

use std::path::{Path, PathBuf};

use key_log::{LOG, MODE, PROBE, lines, wait};
use ngterm_core::ghostty_config::binds::{KeyAction, Mods, PhysicalKey};
use ngterm_term::{GridSize, KeyInput, ModSides, Pane, PaneCommand, PaneConfig, TextRegion, Win32Key};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SIZE: GridSize = GridSize {
    cols: 80,
    rows: 24,
    cell_width: 8,
    cell_height: 16,
};
const ALT_GR: Mods = Mods::CTRL.union(Mods::ALT);

fn clean(command: PaneCommand) -> PaneCommand {
    std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_str().is_some_and(|key| key.starts_with("NGTERM_")))
        .fold(command, PaneCommand::env_remove)
}

/// A pane that runs [`key_log::key_probe`] with the console mode `mode`, once the console host asked for records.
fn probe(log: &Path, mode: u32) -> TestResult<Pane> {
    let command = clean(PaneCommand::new(std::env::current_exe()?))
        .args(["--ignored", "--exact", PROBE, "--nocapture"])
        .env(LOG, log)
        .env(MODE, mode.to_string());
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;
    wait("the probe", || lines(log).join("\n"), |log| log == "ready");
    Ok(pane)
}

fn key<'a>(name: &str, mods: Mods, text: &'a str, record: (u8, u8, u16)) -> KeyInput<'a> {
    let (virtual_key, scan_code, character) = record;
    let input = KeyInput::press(PhysicalKey::new(name).unwrap_or(PhysicalKey::UNIDENTIFIED), mods, text);
    KeyInput {
        sides: if mods == ALT_GR {
            ModSides::ALT
        } else {
            ModSides::empty()
        },
        consumed: if mods == ALT_GR { ALT_GR } else { Mods::empty() },
        win32: Some(Win32Key {
            virtual_key,
            scan_code,
            extended: false,
            character: Some(character),
        }),
        ..input
    }
}

fn press_and_release(pane: &Pane, key: &KeyInput<'_>) -> TestResult {
    pane.key(key)?;
    let character = if key.mods.contains(Mods::ALT) { Some(0) } else { None };
    pane.key(&KeyInput {
        action: KeyAction::Release,
        win32: key.win32.map(|native| Win32Key {
            character: character.or(native.character),
            ..native
        }),
        ..*key
    })?;
    Ok(())
}

#[test]
fn a_program_that_reads_key_records_gets_each_key_with_its_modifiers_and_its_release() -> TestResult {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("keys");
    let pane = probe(&log, 0)?;
    let mut expected = vec!["ready"];
    for (key, records) in [
        (
            key("escape", Mods::empty(), "", (27, 1, 27)),
            ["1 27 27 0", "0 27 27 0"],
        ),
        (key("tab", Mods::SHIFT, "", (9, 15, 9)), ["1 9 9 16", "0 9 9 16"]),
        (key("key_c", Mods::CTRL, "c", (67, 46, 3)), ["1 67 3 8", "0 67 3 8"]),
        (key("key_v", Mods::ALT, "v", (86, 47, 118)), ["1 86 118 2", "0 86 0 2"]),
        // a dead circumflex, then e
        (
            key("key_e", Mods::empty(), "ê", (69, 18, 0xea)),
            ["1 69 234 0", "0 69 234 0"],
        ),
        // AltGr+Q on a German keyboard
        (key("key_q", ALT_GR, "@", (81, 16, 64)), ["1 81 64 9", "0 81 0 9"]),
        // the console host drops the record of Alt+Esc
        (key("escape", Mods::ALT, "", (27, 1, 27)), ["1 27 27 0", "0 27 27 0"]),
    ] {
        press_and_release(&pane, &key)?;
        expected.extend(records);
        if key.key.name() == "escape" && key.mods == Mods::ALT {
            expected.extend(records);
        }
        let expected = expected.join("\n");
        wait(&format!("{key:?}"), || lines(&log).join("\n"), |log| log == expected);
    }
    Ok(())
}

#[test]
fn a_program_that_reads_vt_input_gets_the_bytes_of_each_key() -> TestResult {
    use windows_sys::Win32::System::Console::ENABLE_VIRTUAL_TERMINAL_INPUT;
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("keys");
    let pane = probe(&log, ENABLE_VIRTUAL_TERMINAL_INPUT)?;
    let mut expected = String::new();
    for (key, bytes) in [
        (key("escape", Mods::empty(), "", (27, 1, 27)), "\x1b"),
        (key("tab", Mods::SHIFT, "", (9, 15, 9)), "\x1b[Z"),
        (key("key_c", Mods::CTRL, "c", (67, 46, 3)), "\x03"),
        (key("key_v", Mods::ALT, "v", (86, 47, 118)), "\x1bv"),
        (key("bracket_left", Mods::ALT, "[", (219, 26, 91)), "\x1b["),
        (key("f5", Mods::empty(), "", (116, 63, 0)), "\x1b[15~"),
        (key("key_q", ALT_GR, "@", (81, 16, 64)), "@"),
        (key("escape", Mods::ALT, "", (27, 1, 27)), "\x1b\x1b"),
    ] {
        press_and_release(&pane, &key)?;
        expected.push_str(bytes);
        let typed = || {
            lines(&log)
                .iter()
                .filter_map(|line| line.strip_prefix("1 "))
                .filter_map(|line| line.split(' ').nth(1)?.parse::<u32>().ok())
                .filter_map(char::from_u32)
                .collect::<String>()
        };
        wait(&format!("{key:?}"), typed, |typed| typed == expected);
    }
    Ok(())
}

/// The build of this Windows, from what `ver` prints: `Microsoft Windows [Version 10.0.26100.1]`.
fn windows_build() -> TestResult<u32> {
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "ver"])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(text.split('.').nth(2).ok_or("no build")?.parse()?)
}

/// The console host makes two records of a plain character. ssh in a console is the program of a viewer, and its speed is
/// one of records.
#[test]
fn a_paste_of_a_viewer_reaches_the_program_in_its_console_as_one_record_for_each_character() -> TestResult {
    use ngterm_core::attach_bridge::{Envelope, Message, VERSION};
    if windows_build()? < 26100 {
        println!("skipped: an older console host gets plain characters");
        return Ok(());
    }
    let nonce = "connection";
    let dir = tempfile::tempdir()?;
    let (log, says) = (dir.path().join("keys"), dir.path().join("says"));
    let origin = [Message::Hello, Message::TextInput].map(|message| {
        let (version, nonce) = (VERSION, nonce.into());
        Envelope {
            version,
            nonce,
            message,
        }
        .encode()
    });
    std::fs::write(&says, [&origin.concat()[..], b"said"].concat())?;
    let program = std::env::current_exe()?.display().to_string();
    let command = clean(PaneCommand::new("cmd.exe"))
        .args(["/d", "/c", "type", "says", "&", &program])
        .args(["--ignored", "--exact", PROBE, "--nocapture"])
        .cwd(dir.path())
        .env(LOG, &log)
        .env(MODE, "0");
    let config = PaneConfig {
        attach_bridge: Some(nonce.into()),
        ..PaneConfig::new(SIZE)
    };
    let pane = Pane::spawn(&command, &config)?;
    let screen = || pane.read_text(TextRegion::Viewport).unwrap_or_default();
    wait("the origin's words", screen, |screen| screen.contains("said"));
    let records = || lines(&log).join("\n");
    wait("the probe", records, |log| log == "ready");
    let location = ngterm_term::ClipboardLocation::Standard;
    let pasted = pane.paste("text", ngterm_term::PasteSource::Clipboard, location, false);
    assert_eq!(pasted, Ok(ngterm_term::Paste::Written));
    let end = format!(" {} ", 0xFDE1);
    wait("the end of the frame", records, |log| log.contains(&end));
    let releases = lines(&log).iter().filter(|line| line.starts_with("0 ")).count();
    assert_eq!(releases, 0, "{}", records());
    Ok(())
}

/// Git for Windows' `sh.exe`, found from `git --exec-path` (`<root>/mingw64/libexec/git-core`).
fn msys_sh() -> TestResult<PathBuf> {
    let out = std::process::Command::new("git").arg("--exec-path").output()?;
    let exec = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let root = exec.ancestors().nth(3).ok_or("no Git install root")?;
    Ok(root.join("usr").join("bin").join("sh.exe"))
}

#[test]
fn git_bash_gets_every_key_after_a_resize() -> TestResult {
    let command = clean(PaneCommand::new(msys_sh()?)).args(["-c", "echo ready; exec cat"]);
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;
    let screen = || pane.read_text(TextRegion::Viewport).unwrap_or_default();
    wait("Git Bash", screen, |screen| screen.contains("ready"));
    for (round, cols) in [100, 80, 100, 80].into_iter().enumerate() {
        pane.resize(GridSize { cols, ..SIZE })?;
        for name in ["k", "e", "y"] {
            let unit = name.as_bytes()[0];
            let scan_code = if unit == b'k' { 37 } else { 18 };
            press_and_release(
                &pane,
                &key(
                    &format!("key_{name}"),
                    Mods::empty(),
                    name,
                    (unit.to_ascii_uppercase(), scan_code, unit.into()),
                ),
            )?;
        }
        press_and_release(&pane, &key("enter", Mods::empty(), "", (13, 28, 13)))?;
        // the echo and the copy of `cat`
        wait("the typed line", screen, |screen| {
            screen.lines().filter(|line| line.trim() == "key").count() >= 2 * (round + 1)
        });
    }
    Ok(())
}
