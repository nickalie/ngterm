//! The private machine of the e2e test: a staged `ngterm-headless` in a private state dir, the `ngtermctl` and
//! `ngterm-session` calls against it, and the `sshd` and proxy in front of it ([`World`]).

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ngterm_mobile::KeyPair;
use ngterm_mobile::api::generate_key;

use crate::phone::poll;
use crate::sshd::{Proxy, Sshd, SshdSetup};

/// The staged binaries (`scripts/stage.sh`): `<stage>/bin/{ngterm-headless,ngtermctl,ngterm-session}`.
pub(crate) const STAGE_VARIABLE: &str = "MOBILE_E2E_STAGE";
/// A scratch directory of the test's own, one per run: the private state dir, home, `sshd` files and logs go under it.
pub(crate) const WORK_VARIABLE: &str = "MOBILE_E2E_WORK";
/// A file of the world's scratch directory. While it is there, the presentation streams started tell of no restart,
/// neither in a `pane.respawn` frame nor in the counts of a snapshot, as from an origin before v0.2.10.
pub(crate) const RESPAWNS_HIDDEN: &str = "respawns-hidden";
/// The longest Unix socket path every Unix takes (macOS's `sun_path` holds 104 bytes with the NUL).
pub(crate) const SOCKET_PATH_MAX: usize = 103;

/// The tests that start instances run one at a time ([`one_at_a_time`]).
static INSTANCES: Mutex<()> = Mutex::new(());

/// Held by a test for as long as its instances run: the steps of one test are timed against a machine that is not
/// also starting and serving another test's instances.
pub(crate) fn one_at_a_time() -> MutexGuard<'static, ()> {
    // a test that failed while it held the lock leaves nothing the next one shares
    INSTANCES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The private instance, its `sshd` and the proxy in front of it; torn down in reverse on drop.
pub(crate) struct World {
    pub(crate) proxy: Proxy,
    pub(crate) sshd: Sshd,
    pub(crate) headless: Headless,
    pub(crate) key: KeyPair,
    pub(crate) host_fingerprint: String,
    /// The world's scratch directory: the run's ([`WORK_VARIABLE`]), or a directory of its own under it.
    pub(crate) work: PathBuf,
}

impl World {
    pub(crate) fn start(binary: &Path) -> Self {
        Self::start_in(binary, run_work(), |_| {})
    }

    /// [`World::start`], with `seed` given the instance's private state dir before the instance starts: the saved
    /// state it then restores. The seeded world has a directory of its own, `<work>/c`, so the worlds of the other
    /// tests restore nothing of it.
    pub(crate) fn start_with(binary: &Path, seed: impl FnOnce(&Path)) -> Self {
        Self::start_in(binary, run_work().join("c"), seed)
    }

    fn start_in(binary: &Path, work: PathBuf, seed: impl FnOnce(&Path)) -> Self {
        let stage = PathBuf::from(std::env::var_os(STAGE_VARIABLE).expect("MOBILE_E2E_STAGE: run the script"));
        let user = account();
        let saved = work.join("s");
        fs::create_dir_all(&saved).expect("create the private state dir");
        // a test before this one in the same directory can leave it behind when it fails
        let _ = fs::remove_file(work.join(RESPAWNS_HIDDEN));
        seed(&saved);
        let headless = Headless::start(&stage, &work, &user, None);
        let key = generate_key("ngterm-mobile e2e".to_owned()).expect("a client key");
        let host = generate_key("ngterm-mobile e2e host".to_owned()).expect("a host key");
        let force_command = headless.write_force_command(&work);
        let sshd_dir = work.join("sshd");
        fs::create_dir_all(&sshd_dir).expect("create the sshd directory");
        let sshd = Sshd::start(&SshdSetup {
            binary,
            directory: &sshd_dir,
            user: &user,
            host_key: &host.private_key,
            authorized_key: &key.authorized_key,
            force_command: &force_command,
        })
        .unwrap_or_else(|error| panic!("start sshd: {error}"));
        let proxy = Proxy::start(sshd.port()).expect("start the proxy");
        Self {
            proxy,
            sshd,
            headless,
            key,
            host_fingerprint: host.fingerprint,
            work,
        }
    }
}

/// The run's scratch directory ([`WORK_VARIABLE`]).
fn run_work() -> PathBuf {
    PathBuf::from(std::env::var_os(WORK_VARIABLE).expect("MOBILE_E2E_WORK: run the script"))
}

/// The account the test runs as, which the `sshd` lets in.
pub(crate) fn account() -> String {
    let output = Command::new("id").arg("-un").output().expect("run id");
    String::from_utf8(output.stdout).expect("a user name").trim().to_owned()
}

/// The test's `LLVM_PROFILE_FILE`, set when a coverage run (cargo llvm-cov) runs it: the one variable of the test's own
/// the private environment keeps, so the stage's instrumented binaries write their coverage where the run reads it.
fn profile_file() -> Option<std::ffi::OsString> {
    std::env::var_os("LLVM_PROFILE_FILE")
}

/// The private environment every process of the instance runs with.
pub(crate) struct Private {
    pub(crate) stage: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) user: String,
    /// A directory of the machine's further programs, found after the stage's: another app's CLI, an `ssh` of the
    /// test's own.
    pub(crate) more: Option<PathBuf>,
}

impl Private {
    /// `program` with only the private environment: no `NGTERM_*` of the test's, no `XDG_*`.
    pub(crate) fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("NGTERM_STATE_DIR", &self.state)
            .env("HOME", &self.home)
            // the phones' keys file is the private home's, never the account's
            .env("NGTERM_SSH_FIXTURE", &self.home)
            .env("PATH", self.path())
            .env("SHELL", "/bin/bash")
            .env("USER", &self.user)
            .env("LOGNAME", &self.user)
            .env("LANG", "C.UTF-8");
        // a coverage run's profile destination (cargo llvm-cov), where the stage's binaries' coverage goes
        if let Some(profile) = profile_file() {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        command
    }

    /// Starts the app, its log and recorded pid under `work`.
    fn launch(&self, work: &Path) -> Child {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(work.join("headless.log"))
            .expect("open the headless log");
        let child = self
            .command(&self.stage.join("bin/ngterm-headless"))
            // the private home's shells stay as the test sets them up: no skill, no hooks, no rc line
            .arg("--skip-agent-setup")
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("the log"))
            .stderr(log)
            .spawn()
            .expect("start ngterm-headless");
        fs::write(work.join("headless.pid"), child.id().to_string()).expect("record the instance's pid");
        child
    }

    /// The attach clients of the machine's logins: the processes with this private home that run
    /// `ngterm-session attach`.
    pub(crate) fn attach_clients(&self) -> Vec<u32> {
        let home = format!("HOME={}", self.home.display());
        let holds = |path: PathBuf, matches: &dyn Fn(&[&[u8]]) -> bool| {
            fs::read(path).is_ok_and(|bytes| matches(&bytes.split(|byte| *byte == 0).collect::<Vec<_>>()))
        };
        fs::read_dir("/proc")
            .expect("read /proc")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| {
                let process = Path::new("/proc").join(pid.to_string());
                holds(process.join("cmdline"), &|words| {
                    words
                        .get(1)
                        .is_some_and(|word| *word == b"attach" || *word == b"attach-bridge")
                }) && holds(process.join("environ"), &|words| words.contains(&home.as_bytes()))
            })
            .collect()
    }

    pub(crate) fn path(&self) -> String {
        let more = self
            .more
            .as_ref()
            .map(|directory| format!("{}:", directory.display()))
            .unwrap_or_default();
        format!("{}:{more}/usr/bin:/bin", self.stage.join("bin").display())
    }
}

/// The private `ngterm-headless` and the commands run against it.
pub(crate) struct Headless {
    pub(crate) child: Child,
    pub(crate) private: Private,
}

impl Headless {
    /// Starts an instance whose private directories, log and recorded pid go under `work`, with `more` on its `PATH`
    /// ([`Private::more`]).
    pub(crate) fn start(stage: &Path, work: &Path, user: &str, more: Option<&Path>) -> Self {
        let private = Private {
            stage: stage.to_owned(),
            state: work.join("s"),
            home: work.join("home"),
            user: user.to_owned(),
            more: more.map(Path::to_owned),
        };
        for directory in [&private.state, &private.home] {
            fs::create_dir_all(directory).expect("create a private directory");
        }
        let socket = private.state.join("ngterm.sock");
        assert!(
            socket.as_os_str().len() <= SOCKET_PATH_MAX,
            "the control socket path is too long for a Unix socket ({}); give MOBILE_E2E_WORK a shorter path",
            socket.display()
        );
        // for the script's exit trap, which reaps through the same namespace when the test dies without unwinding
        let namespace = ngterm_core::live::socket_directory(&private.state);
        fs::write(work.join("live-dir"), &namespace).expect("record the live sessions' namespace");
        let child = private.launch(work);
        let headless = Self { child, private };
        headless.wait_serving();
        headless
    }

    /// Stops the instance as an update or a restart of its app does, with its live sessions left to run, calls `between`
    /// while no app serves, and starts the app again on the same state.
    pub(crate) fn relaunch(&mut self, work: &Path, between: impl FnOnce(&Private)) {
        self.stop();
        between(&self.private);
        self.child = self.private.launch(work);
        self.wait_serving();
    }

    fn wait_serving(&self) {
        poll("the private instance's control socket", || {
            self.ctl(&["live", "tree", "--json"]).ok()
        });
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.private.state.join("ngterm.sock")
    }

    /// `ngtermctl ARGUMENTS --socket <private socket>`: what it printed, or why it failed.
    pub(crate) fn ctl(&self, arguments: &[&str]) -> Result<String, String> {
        self.ctl_fed(arguments, None)
    }

    /// [`Headless::ctl`] with `input` on its standard input (a hook's payload), or none.
    pub(crate) fn ctl_fed(&self, arguments: &[&str], input: Option<&[u8]>) -> Result<String, String> {
        let mut child = self
            .private
            .command(&self.private.stage.join("bin/ngtermctl"))
            .args(arguments)
            .arg("--socket")
            .arg(self.socket())
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // dropped at the end of the block: the command reads to its end
            stdin.write_all(input).map_err(|error| error.to_string())?;
        }
        let output = child.wait_with_output().map_err(|error| error.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success() {
            Ok(stdout)
        } else {
            Err(format!("{stdout}{}", String::from_utf8_lossy(&output.stderr)))
        }
    }

    /// The private instance's `live tree`, as (id, name) pairs.
    pub(crate) fn tree(&self) -> Vec<(String, String)> {
        let Ok(output) = self.ctl(&["live", "tree", "--json"]) else {
            return Vec::new();
        };
        let reply: serde_json::Value = serde_json::from_str(&output).expect("live tree's json");
        reply["result"]["remote"]["sessions"]
            .as_array()
            .map(|sessions| {
                sessions
                    .iter()
                    .map(|session| (text(&session["id"]), text(&session["name"])))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The `sshd`'s forced command: the private environment (with a coverage run's profile destination, so the
    /// stage's binaries the logins run count too), then the client's command. While [`RESPAWNS_HIDDEN`] is there, a
    /// presentation stream tells of no restart.
    pub(crate) fn write_force_command(&self, work: &Path) -> PathBuf {
        let path = work.join("force-command.sh");
        let profile = profile_file()
            .map(|profile| format!("export LLVM_PROFILE_FILE={}\n", quoted(&profile.to_string_lossy())))
            .unwrap_or_default();
        let script = format!(
            "#!/bin/sh\n\
             export NGTERM_STATE_DIR={state}\n\
             export HOME={home}\n\
             export PATH={path}\n\
             {profile}\
             if [ -e {hidden} ]; then\n\
             case \"$SSH_ORIGINAL_COMMAND\" in\n\
             *\"live present\"*) /bin/sh -c \"$SSH_ORIGINAL_COMMAND\" | sed -u {drop}; exit ;;\n\
             esac\n\
             fi\n\
             exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
            state = quoted(&self.private.state.display().to_string()),
            home = quoted(&self.private.home.display().to_string()),
            path = quoted(&self.private.path()),
            hidden = quoted(&work.join(RESPAWNS_HIDDEN).display().to_string()),
            drop = quoted(r#"/"kind":"pane.respawn"/d; s/"generations":{[^}]*}/"generations":{}/"#),
        );
        fs::write(&path, script).expect("write the forced command");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make it executable");
        path
    }

    /// Stops the instance (its own child, by its handle) and ends every session left in its namespace through the
    /// namespace's own session server.
    pub(crate) fn reap(&mut self) {
        self.stop();
        self.reap_sessions();
    }

    fn stop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Kills every session the private namespace's server holds, until the server, left empty, has gone (after its
    /// idle grace), so no process of the stage outlives the test; then removes the namespace's directory.
    fn reap_sessions(&self) {
        let namespace = ngterm_core::live::socket_directory(&self.private.state);
        let session = self.private.stage.join("bin/ngterm-session");
        let run = |arguments: &[&str]| {
            self.private
                .command(&session)
                .env("NGTERM_LIVE_DIR", &namespace)
                .args(arguments)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
        };
        // each call is a client of the server and restarts its idle grace, so the wait for it to go watches its
        // socket instead
        let socket = Path::new(&namespace).join("server.sock");
        for _ in 0..3 {
            // `list` never starts a server and lists nothing when none runs, so a failing `list` is a client error
            // (a timeout, a refused connect): try again in the next round
            let listed = match run(&["list", "--short"]) {
                Ok(listed) if listed.status.success() => String::from_utf8_lossy(&listed.stdout).into_owned(),
                _ => String::new(),
            };
            let names: Vec<&str> = listed.split_whitespace().collect();
            if !names.is_empty() {
                let _ = run(&[["kill", "--force"].as_slice(), &names].concat());
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if !socket.exists() {
                    // the namespace is this run's alone (hashed from its private state dir): nothing else uses it
                    let _ = fs::remove_dir_all(&namespace);
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        eprintln!("reap: the session server of {namespace} is still running; it and the directory are left behind");
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        self.reap();
    }
}

pub(crate) fn text(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub(crate) fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
