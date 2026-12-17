//! The browser opener a pane's programs reach: a POSIX `xdg-open` stand-in that runs `ngtermctl browser open` for
//! the pane's session, so a web address a program opens shows in the browser of the machine that shows the session
//! (the viewer's, for a session attached from another machine; `ngterm_core::commands::browser`).
//!
//! - [`Host`](crate::Host) appends its directory to `PATH` after ngterm's own, so a system `xdg-open` still wins: on
//!   a desktop it opens the address there, and on a machine with no display it runs `BROWSER`, which names this
//!   script. A machine with no `xdg-open` at all (a headless server) gets this one.
//! - `BROWSER` is set only when the pane would get none and the script's path has no white space, as `xdg-open` and
//!   Python split the variable on it.
//! - Windows and macOS programs open addresses through their own system calls (`start`, `open`), which a stand-in on
//!   `PATH` does not reach; only programs that read `BROWSER` use it there, and Windows gets no script.

use std::io;
use std::path::{Path, PathBuf};

/// The stand-in's file name, the command programs on Linux and the BSDs run to open an address.
pub const OPENER_NAME: &str = "xdg-open";
/// The directory under the state directory that holds the stand-in.
pub const OPENER_DIR: &str = "opener";

/// The stand-in's text for the `ngtermctl` at `ctl`: the pane's socket and session, when it has them, go on the line.
#[must_use]
pub fn script(ctl: &Path) -> String {
    let quoted = ctl.to_string_lossy().replace('\'', r"'\''");
    format!(
        r#"#!/bin/sh
# Written by ngterm: opens a web address in the browser of the machine that shows this terminal session.
url=$1
shift $#
if [ -n "${{NGTERM_SOCKET:-}}" ]; then set -- "$@" --socket "$NGTERM_SOCKET"; fi
if [ -n "${{NGTERM_SESSION_ID:-}}" ]; then set -- "$@" --target "$NGTERM_SESSION_ID"; fi
exec '{quoted}' browser open "$@" -- "$url"
"#
    )
}

/// Writes the stand-in for the `ngtermctl` beside `bin_dir` under `state_dir`, and answers its path; `None` on Windows,
/// without that `ngtermctl`, or when it cannot be written (logged).
#[must_use]
pub fn installed(state_dir: &Path, bin_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let ctl = bin_dir?.join("ngtermctl");
    if !ctl.is_file() {
        return None;
    }
    match install(&state_dir.join(OPENER_DIR), &ctl) {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the browser opener for panes cannot be written");
            None
        }
    }
}

/// Writes the stand-in for `ctl` into `dir` (mode 0755) unless it already holds that text, through a file renamed into
/// place, so a program never runs it half written.
///
/// # Errors
///
/// Creating `dir`, writing or renaming the file.
pub fn install(dir: &Path, ctl: &Path) -> io::Result<PathBuf> {
    let path = dir.join(OPENER_NAME);
    let text = script(ctl);
    if std::fs::read_to_string(&path).is_ok_and(|held| held == text) {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    let staged = dir.join(format!(".{OPENER_NAME}.{}", std::process::id()));
    std::fs::write(&staged, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&staged, &path)?;
    Ok(path)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::process::Command;

    use super::*;

    /// A fake `ngtermctl` that prints its arguments one per line.
    fn echo_ctl(dir: &Path) -> PathBuf {
        let ctl = dir.join("bin").join("ngtermctl");
        std::fs::create_dir_all(ctl.parent().unwrap()).unwrap();
        ngterm_host::fakes::write_executable(&ctl, "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\n")
            .unwrap();
        ctl
    }

    fn run(opener: &Path, env: &[(&str, &str)], url: &str) -> Vec<String> {
        let output = Command::new(opener)
            .arg(url)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_opener_runs_browser_open_for_the_panes_socket_and_session() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = echo_ctl(dir.path());
        let opener = installed(dir.path(), ctl.parent()).unwrap();
        assert_eq!(opener, dir.path().join("opener/xdg-open"));
        let env = [("NGTERM_SOCKET", "/s/ngterm.sock"), ("NGTERM_SESSION_ID", "ABC")];
        assert_eq!(
            run(&opener, &env, "http://localhost:8791/a b?c=1"),
            [
                "browser",
                "open",
                "--socket",
                "/s/ngterm.sock",
                "--target",
                "ABC",
                "--",
                "http://localhost:8791/a b?c=1"
            ]
        );
        // outside a session the command's own defaults apply
        assert_eq!(
            run(&opener, &[], "https://example.com"),
            ["browser", "open", "--", "https://example.com"]
        );
    }

    #[test]
    fn a_quote_in_the_ctl_path_stays_one_word() {
        let dir = tempfile::tempdir().unwrap();
        let quoted = dir.path().join("it's here");
        let ctl = echo_ctl(&quoted);
        let opener = installed(&quoted, ctl.parent()).unwrap();
        assert_eq!(run(&opener, &[], "http://x"), ["browser", "open", "--", "http://x"]);
    }

    #[test]
    fn no_ctl_means_no_opener_and_a_held_text_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(installed(dir.path(), Some(dir.path())), None);
        assert_eq!(installed(dir.path(), None), None);
        let ctl = echo_ctl(dir.path());
        let first = install(&dir.path().join("o"), &ctl).unwrap();
        let modified = std::fs::metadata(&first).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(install(&dir.path().join("o"), &ctl).unwrap(), first);
        assert_eq!(std::fs::metadata(&first).unwrap().modified().unwrap(), modified);
        let other = dir.path().join("elsewhere/ngtermctl");
        install(&dir.path().join("o"), &other).unwrap();
        assert!(std::fs::read_to_string(&first).unwrap().contains("elsewhere/ngtermctl"));
    }

    #[test]
    fn an_unwritable_directory_gives_no_opener() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = echo_ctl(dir.path());
        let blocked = dir.path().join("state");
        std::fs::write(&blocked, "a file, not a directory").unwrap();
        assert_eq!(installed(&blocked, ctl.parent()), None);
    }
}
