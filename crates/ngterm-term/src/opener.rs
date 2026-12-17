//! The browser opener a pane's programs reach: a POSIX `xdg-open` stand-in that runs `ngtermctl browser open` for
//! the pane's session and pane, so a web address a program opens shows in the browser of the machine that shows that
//! pane (the viewer's, for a pane led from another machine; `ngterm_core::commands::browser`).
//!
//! - [`Host`](crate::Host) appends its directory to `PATH` after ngterm's own, so a system `xdg-open` still wins: on
//!   a desktop it opens the address there, and on a machine with no display it runs `BROWSER`, which names this
//!   script. A machine with no `xdg-open` at all (a headless server) gets this one.
//! - `BROWSER` is set only when the pane would get none and the script's path has no white space, as `xdg-open` and
//!   Python split the variable on it.
//! - Only an http or https address in a session goes to ngterm. Anything else (a file `cargo doc --open` names, an
//!   address in the quick terminal), and an address ngterm refuses, goes to the machine's own opener: the first
//!   `xdg-open` on `PATH` that is not an ngterm stand-in, or `open` on macOS, with `BROWSER` unset when it names
//!   an ngterm stand-in. A pane of an ngterm started inside another ngterm's pane has both stand-ins, so each one
//!   knows any stand-in by its [`MARKER`] line, not only itself, and the two never call each other.
//! - Windows and macOS programs open addresses through their own system calls (`start`, `open`), which a stand-in on
//!   `PATH` does not reach; only programs that read `BROWSER` use it there, and Windows gets no script.

use std::io;
use std::path::{Path, PathBuf};

/// The stand-in's file name, the command programs on Linux and the BSDs run to open an address.
const OPENER_NAME: &str = "xdg-open";
/// The directory under the state directory that holds the stand-in.
const OPENER_DIR: &str = "opener";
/// The machine's own opener on macOS, which has no `xdg-open`.
const MACOS_OPENER: &str = "/usr/bin/open";
/// The start of the stand-in's second line, by which every ngterm stand-in, of any instance, knows the others.
const MARKER: &str = "# Written by ngterm: ";

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// The stand-in for the `ngtermctl` at `ctl`; what it cannot hand to ngterm goes to `system`, else to the first
/// `xdg-open` on `PATH` that is not an ngterm stand-in.
fn script(ctl: &Path, system: Option<&Path>) -> String {
    let fallback = match system {
        Some(system) => format!("exec {} \"$url\"\n", quoted(system)),
        None => format!(
            r#"set -f
IFS=:
for dir in $PATH; do
	if [ -n "$dir" ] && [ -x "$dir/{OPENER_NAME}" ] && ! stand_in "$dir/{OPENER_NAME}"; then exec "$dir/{OPENER_NAME}" "$url"; fi
done
"#
        ),
    };
    format!(
        r#"#!/bin/sh
{MARKER}opens a web address in the browser of the machine that shows this terminal pane.
stand_in() {{ {{ read -r _ && read -r line; }} <"$1" 2>/dev/null && case $line in "{MARKER}"*) true ;; *) false ;; esac; }}
url=$1
refused=
case $url in
http://* | https://*)
	if [ -n "${{NGTERM_SESSION_ID:-}}" ]; then
		set -- --target "$NGTERM_SESSION_ID"
		if [ -n "${{NGTERM_SOCKET:-}}" ]; then set -- "$@" --socket "$NGTERM_SOCKET"; fi
		if [ -n "${{NGTERM_PANE_ID:-}}" ]; then set -- "$@" --pane-id "$NGTERM_PANE_ID"; fi
		refused=$({ctl} browser open "$@" -- "$url" 2>&1 >/dev/null) && exit 0
	fi
	;;
esac
if [ -n "${{BROWSER:-}}" ] && stand_in "$BROWSER"; then unset BROWSER; fi
{fallback}if [ -n "$refused" ]; then printf '%s\n' "$refused" >&2; fi
printf '%s\n' "{OPENER_NAME}: no opener for $url" >&2
exit 3
"#,
        ctl = quoted(ctl),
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
    let system = cfg!(target_os = "macos").then(|| Path::new(MACOS_OPENER));
    match install(&state_dir.join(OPENER_DIR), &ctl, system) {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the browser opener for panes cannot be written");
            None
        }
    }
}

/// Writes the stand-in for `ctl` into `dir` (mode 0755) unless it already holds that text, through a file renamed into
/// place, so a program never runs it half written.
fn install(dir: &Path, ctl: &Path, system: Option<&Path>) -> io::Result<PathBuf> {
    let path = dir.join(OPENER_NAME);
    let text = script(ctl, system);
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

    /// A fake system opener at `dir/name` that writes its argument and the `BROWSER` it saw to `dir/opened`.
    fn fake_system(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        let text = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" \"BROWSER=${{BROWSER-unset}}\" > {}\n",
            quoted(&dir.join("opened"))
        );
        ngterm_host::fakes::write_executable(&path, &text).unwrap();
        path
    }

    fn lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Runs the stand-in through `sh`: an exec of the file could meet a write descriptor that a parallel test's fork
    /// copied from `install` (`ETXTBSY`).
    fn run(opener: &Path, path: &str, env: &[(&str, &str)], url: &str) -> Output {
        Command::new("/bin/sh")
            .arg(opener)
            .arg(url)
            .env_clear()
            .env("PATH", path)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    struct Setup {
        _dir: tempfile::TempDir,
        root: PathBuf,
        opener: PathBuf,
        path: String,
    }

    /// An opener with a fake `ngtermctl`, and a fake system `xdg-open` after the opener's own directory on `PATH`.
    fn setup(name: &str) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(name);
        let ctl = fake_ctl(&root);
        let opener = install(&root.join(OPENER_DIR), &ctl, None).unwrap();
        fake_system(&root.join("system"), OPENER_NAME);
        let path = format!(
            "{}:{}:/usr/bin:/bin",
            opener.parent().unwrap().display(),
            root.join("system").display()
        );
        Setup {
            _dir: dir,
            root,
            opener,
            path,
        }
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
        let output = run(&opener, "/usr/bin:/bin", &SESSION, "http://localhost:8791/a b?c=1");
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
    fn anything_but_a_web_address_in_a_session_goes_to_the_machines_own_opener() {
        let it = setup("plain");
        let opened = it.root.join("system/opened");
        let own = it.opener.to_string_lossy().into_owned();
        let browser_own = [("BROWSER", own.as_str())];
        let cases: [(Vars<'_>, &str, &str); 4] = [
            (&SESSION, "/tmp/doc/index.html", "BROWSER=unset"),
            (&[], "https://example.com/", "BROWSER=unset"),
            (&browser_own, "https://example.com/", "BROWSER=unset"),
            (&[("BROWSER", "firefox")], "mailto:a@b", "BROWSER=firefox"),
        ];
        for (env, url, browser) in cases {
            std::fs::remove_file(&opened).ok();
            let output = run(&it.opener, &it.path, env, url);
            assert!(output.status.success(), "{url}: {output:?}");
            assert_eq!(lines(&opened), [url, browser], "{url}");
        }
        assert!(!it.root.join("ctl.args").exists(), "ngterm is never asked");
    }

    #[test]
    fn a_refused_address_goes_to_the_machines_opener_and_with_none_fails_with_the_refusal() {
        let it = setup("refused");
        let refuses = [SESSION[0], SESSION[1], ("CTL_REFUSES", "1")];
        let output = run(&it.opener, &it.path, &refuses, "http://x/");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(lines(&it.root.join("system/opened")), ["http://x/", "BROWSER=unset"]);

        let alone = it.opener.parent().unwrap().display().to_string();
        let output = run(&it.opener, &alone, &refuses, "http://x/");
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("refused\n"), "{stderr}");
    }

    #[test]
    fn two_instances_stand_ins_never_call_each_other() {
        let it = setup("nested");
        let inner = install(&it.root.join("inner"), &fake_ctl(&it.root.join("i")), None).unwrap();
        let outer = it.opener.to_string_lossy().into_owned();
        let dirs = format!(
            "{}:{}",
            it.opener.parent().unwrap().display(),
            inner.parent().unwrap().display()
        );
        let refuses = [
            SESSION[0],
            SESSION[1],
            ("CTL_REFUSES", "1"),
            ("BROWSER", outer.as_str()),
        ];
        for url in ["http://x/", "/tmp/doc/index.html"] {
            let started = std::time::Instant::now();
            let output = run(&inner, &dirs, &refuses, url);
            assert_eq!(output.status.code(), Some(3), "{url}: {output:?}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{url}");

            let opened = it.root.join("system/opened");
            std::fs::remove_file(&opened).ok();
            let with_system = format!("{dirs}:{}:/usr/bin:/bin", it.root.join("system").display());
            let output = run(&inner, &with_system, &refuses, url);
            assert!(output.status.success(), "{url}: {output:?}");
            assert_eq!(lines(&opened), [url, "BROWSER=unset"], "{url}");
        }
    }

    #[test]
    fn a_named_system_opener_takes_what_ngterm_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = fake_ctl(dir.path());
        let system = fake_system(&dir.path().join("system"), "open");
        let opener = install(&dir.path().join(OPENER_DIR), &ctl, Some(&system)).unwrap();
        let output = run(&opener, "/usr/bin:/bin", &[], "/tmp/f.html");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            lines(&dir.path().join("system/opened")),
            ["/tmp/f.html", "BROWSER=unset"]
        );
    }

    #[test]
    fn a_quote_in_the_paths_stays_one_word() {
        let it = setup("it's here");
        let output = run(&it.opener, &it.path, &SESSION, "http://x");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            lines(&it.root.join("ctl.args")).last().map(String::as_str),
            Some("http://x")
        );
        assert!(run(&it.opener, &it.path, &[], "/f").status.success());
        assert_eq!(lines(&it.root.join("system/opened"))[0], "/f");
    }

    #[test]
    fn no_ctl_means_no_opener_and_a_held_text_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(installed(dir.path(), Some(dir.path())), None);
        assert_eq!(installed(dir.path(), None), None);
        let ctl = fake_ctl(dir.path());
        let first = install(&dir.path().join("o"), &ctl, None).unwrap();
        let modified = std::fs::metadata(&first).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(install(&dir.path().join("o"), &ctl, None).unwrap(), first);
        assert_eq!(std::fs::metadata(&first).unwrap().modified().unwrap(), modified);
        let other = dir.path().join("elsewhere/ngtermctl");
        install(&dir.path().join("o"), &other, None).unwrap();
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
