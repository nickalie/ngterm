//! The browser opener a pane's programs reach on Linux and the BSDs: an `xdg-open` stand-in that runs
//! `ngtermctl browser open` for the pane's session and pane, so a web address a program opens shows in the browser of
//! the machine that shows that pane (the viewer's, for a pane led from another machine; `ngterm_core::commands::browser`).
//!
//! The stand-in never stands in front of the machine's own opener, so it never runs one: [`Host`](crate::Host) puts
//! its directory last on `PATH`, so a system `xdg-open` wins, and names it as `BROWSER` only on a machine with no
//! display. It hands ngterm an http or https address of a session pane and fails on anything else, so the program
//! prints the address itself. macOS and Windows programs open addresses through `open` and `start`, which a stand-in
//! does not reach, so they get none.

use std::io;
use std::path::{Path, PathBuf};

/// The stand-in's file name, the command programs on Linux and the BSDs run to open an address.
const OPENER_NAME: &str = "xdg-open";
/// The directory under the state directory that holds the stand-in.
const OPENER_DIR: &str = "opener";

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// The stand-in for the `ngtermctl` at `ctl`.
fn script(ctl: &Path) -> String {
    format!(
        r#"#!/bin/sh
# Written by ngterm: opens a web address in the browser of the machine that shows this terminal pane.
url=$1
case $url in
http://* | https://*) ;;
*)
	printf '%s\n' "{OPENER_NAME}: ngterm opens only web addresses: $url" >&2
	exit 3
	;;
esac
if [ -z "${{NGTERM_SESSION_ID:-}}" ]; then
	printf '%s\n' "{OPENER_NAME}: not in an ngterm session: $url" >&2
	exit 3
fi
set -- --target "$NGTERM_SESSION_ID"
if [ -n "${{NGTERM_SOCKET:-}}" ]; then set -- "$@" --socket "$NGTERM_SOCKET"; fi
if [ -n "${{NGTERM_PANE_ID:-}}" ]; then set -- "$@" --pane-id "$NGTERM_PANE_ID"; fi
{ctl} browser open "$@" -- "$url" >/dev/null || exit 3
"#,
        ctl = quoted(ctl),
    )
}

/// Writes the stand-in for the `ngtermctl` beside `bin_dir` under `state_dir`, and answers its path; `None` on Windows
/// and macOS, without that `ngtermctl`, or when it cannot be written (logged).
#[must_use]
pub fn installed(state_dir: &Path, bin_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(any(windows, target_os = "macos")) {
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
fn install(dir: &Path, ctl: &Path) -> io::Result<PathBuf> {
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
#[cfg(all(unix, not(target_os = "macos")))]
mod tests {
    use std::process::{Command, Output};

    use super::*;

    /// A fake `ngtermctl` that writes its arguments to `ctl.args`, prints `ok` as the real one does, and refuses when
    /// `CTL_REFUSES` is set.
    fn fake_ctl(dir: &Path) -> PathBuf {
        let ctl = dir.join("bin").join("ngtermctl");
        std::fs::create_dir_all(ctl.parent().unwrap()).unwrap();
        let log = dir.join("ctl.args");
        let text = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nif [ -n \"$CTL_REFUSES\" ]; then echo refused >&2; exit 1; fi\necho ok\n",
            quoted(&log)
        );
        ngterm_host::fakes::write_executable(&ctl, &text).unwrap();
        ctl
    }

    fn lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Runs the stand-in through `sh`: an exec of the file could meet a write descriptor that a parallel test's fork
    /// copied from `install` (`ETXTBSY`).
    fn run(opener: &Path, env: &[(&str, &str)], url: &str) -> Output {
        Command::new("/bin/sh")
            .arg(opener)
            .arg(url)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    type Vars<'a> = &'a [(&'a str, &'a str)];

    const SESSION: [(&str, &str); 3] = [
        ("NGTERM_SOCKET", "/s/ngterm.sock"),
        ("NGTERM_SESSION_ID", "ABC"),
        ("NGTERM_PANE_ID", "PANE"),
    ];

    #[test]
    fn a_web_address_in_a_session_goes_to_ngterm_for_its_pane_and_prints_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let ctl = fake_ctl(dir.path());
        let opener = installed(dir.path(), ctl.parent()).unwrap();
        assert_eq!(opener, dir.path().join("opener/xdg-open"));
        assert_eq!(std::fs::metadata(&opener).unwrap().permissions().mode() & 0o777, 0o755);
        let output = run(&opener, &SESSION, "http://localhost:8791/a b?c=1");
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty() && output.stderr.is_empty(), "{output:?}");
        assert_eq!(
            lines(&dir.path().join("ctl.args")),
            [
                "browser",
                "open",
                "--target",
                "ABC",
                "--socket",
                "/s/ngterm.sock",
                "--pane-id",
                "PANE",
                "--",
                "http://localhost:8791/a b?c=1"
            ]
        );
    }

    #[test]
    fn anything_ngterm_does_not_open_fails_with_the_reason_so_the_program_prints_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = fake_ctl(dir.path());
        let opener = install(&dir.path().join(OPENER_DIR), &ctl).unwrap();
        let refuses = [SESSION[0], SESSION[1], ("CTL_REFUSES", "1")];
        let cases: [(Vars<'_>, &str, &str); 3] = [
            (&SESSION, "/tmp/doc/index.html", "only web addresses"),
            (&[], "https://example.com/", "not in an ngterm session"),
            (&refuses, "http://x/", "refused"),
        ];
        for (env, url, reason) in cases {
            let started = std::time::Instant::now();
            let output = run(&opener, env, url);
            assert_eq!(output.status.code(), Some(3), "{url}: {output:?}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{url}");
            assert!(output.stdout.is_empty(), "{url}: {output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(reason), "{url}: {stderr}");
        }
    }

    #[test]
    fn a_quote_in_the_paths_stays_one_word() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("it's here");
        let ctl = fake_ctl(&root);
        let opener = install(&root.join(OPENER_DIR), &ctl).unwrap();
        let output = run(&opener, &SESSION, "http://x");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            lines(&root.join("ctl.args")).last().map(String::as_str),
            Some("http://x")
        );
    }

    #[test]
    fn no_ctl_means_no_opener_and_a_held_text_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(installed(dir.path(), Some(dir.path())), None);
        assert_eq!(installed(dir.path(), None), None);
        let ctl = fake_ctl(dir.path());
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
        let ctl = fake_ctl(dir.path());
        let blocked = dir.path().join("state");
        std::fs::write(&blocked, "a file, not a directory").unwrap();
        assert_eq!(installed(&blocked, ctl.parent()), None);
    }
}
