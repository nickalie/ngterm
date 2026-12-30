use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ngterm_core::paths::MapEnv;
use ngterm_core::persist::AppSettings;
use ngterm_core::phones::invite::LIFETIME;
use ngterm_core::phones::{AuthorizedPhones, PhoneKey};
use ngterm_core::remote::tree::RemoteCommandResult;

use super::*;
use crate::settings::Tab;
use crate::settings::tests::{Harness, bounds, click, harness_with};

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const PHONE_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN3E0V3cyG8bXmMEn8VhBoQPkGg8LLbsCxH7mLpg8Z4h";
/// A key made for the tests of upstream; nothing accepts it.
const INVITE_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2QgAAAIjIhbFIyIWx
SAAAAAtzc2gtZWQyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2Qg
AAAEAtBrigA88LXhvB+7ojwvVOZMzKXX963M/8RL75JtXWxDqzJaizPyIEuWSayJWZD6LF
eesKbQXDdLlMfySgsrZCAAAAAAECAwQF
-----END OPENSSH PRIVATE KEY-----
";
const NOW: i64 = 1_796_131_200;

/// A host with an sshd that answers, and another one's program.
pub(crate) struct Host {
    root: tempfile::TempDir,
    listening: Arc<AtomicBool>,
    now: Arc<AtomicI64>,
    /// The app's one desk, which each popup shares.
    desk: PhoneDesk,
}

impl Host {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("keys")).unwrap();
        std::fs::write(
            root.path().join("keys/ssh_host_ed25519_key.pub"),
            format!("{HOST_KEY} root@host\n"),
        )
        .unwrap();
        ngterm_host::fakes::write_executable(&root.path().join("sshd-other"), "").unwrap();
        let listening = Arc::new(AtomicBool::new(true));
        Self {
            desk: Self::desk(root.path(), Arc::clone(&listening)),
            root,
            listening,
            now: Arc::new(AtomicI64::new(NOW)),
        }
    }

    fn desk(root: &Path, listening: Arc<AtomicBool>) -> PhoneDesk {
        let answer = |status, stdout: String| {
            Some(RemoteCommandResult {
                status,
                stdout,
                stderr: String::new(),
            })
        };
        let identity = HostIdentity::new("me", root.join("home"), root.join("keys"));
        let identity = identity.running(move |argv| match argv[0].as_str() {
            "ssh-keyscan" if listening.load(Ordering::SeqCst) => answer(0, format!("host {HOST_KEY}\n")),
            "ssh-keyscan" => answer(1, String::new()),
            "ssh-keygen" => {
                std::fs::write(argv.last()?, INVITE_KEY).ok()?;
                answer(0, String::new())
            }
            "tailscale" => answer(0, r#"{"Self":{"DNSName":"box.tail.net."}}"#.to_owned()),
            _ => answer(
                0,
                "port 22\nauthorizedkeysfile .ssh/authorized_keys\npermittunnel no\n".to_owned(),
            ),
        });
        PhoneDesk::new(identity, Ok("/opt/ngterm/ngtermctl".to_owned()))
    }

    fn keys_file(&self) -> PathBuf {
        self.root.path().join("home/.ssh/authorized_keys")
    }

    /// Makes the page available over this host.
    pub(crate) fn install(&self, cx: &mut App) {
        cx.set_global(Installed(self.desk.clone()));
    }

    /// Issues a code that no page shows.
    pub(crate) fn issue(&self) {
        let endpoint = Endpoint {
            address: "box.tail.net".to_owned(),
            port: 22,
        };
        let invitation = self.desk.invite(&PairingSshd::default(), &endpoint, NOW);
        assert!(matches!(invitation, Invitation::Issued(..)), "{invitation:?}");
    }

    /// The ids of the codes that sshd would accept.
    pub(crate) fn codes(&self) -> Vec<uuid::Uuid> {
        let text = std::fs::read_to_string(self.keys_file()).unwrap_or_default();
        text.lines()
            .filter_map(|line| line.split("ngterm-pairing:").nth(1))
            .map(|tag| tag[..36].parse().unwrap())
            .collect()
    }

    /// A phone named `name` uses the only code.
    pub(crate) fn scan(&self, name: &str) {
        let codes = self.codes();
        assert_eq!(codes.len(), 1);
        AuthorizedPhones::new(self.keys_file())
            .redeem(
                codes[0],
                &PhoneKey::parse(PHONE_KEY).unwrap(),
                name,
                || NOW,
                String::new,
            )
            .unwrap();
    }

    /// While `body` runs, the keys file is a directory, which no edit can replace.
    fn with_broken_keys_file(&self, body: impl FnOnce()) {
        let (file, aside) = (self.keys_file(), self.root.path().join("aside"));
        std::fs::rename(&file, &aside).unwrap();
        std::fs::create_dir(&file).unwrap();
        body();
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&aside, &file).unwrap();
    }

    /// The popup on the Phones page, its first check done.
    pub(in crate::settings) fn page<'a>(
        &self,
        cx: &'a mut TestAppContext,
        settings: AppSettings,
    ) -> (Harness, &'a mut VisualTestContext) {
        cx.update(|cx| self.install(cx));
        let (mut h, cx) = harness_with(cx, settings, self.desk.clone());
        let now = Arc::clone(&self.now);
        phones(&h, cx).update(cx, |phones, _| {
            phones.clock = Rc::new(move || now.load(Ordering::SeqCst));
        });
        h.tab(cx, Tab::Phones);
        pass(cx, SETTLE);
        (h, cx)
    }

    pub(crate) fn later(&self, seconds: i64) {
        self.now.fetch_add(seconds, Ordering::SeqCst);
    }
}

pub(in crate::settings) fn phones(h: &Harness, cx: &VisualTestContext) -> Entity<Phones> {
    h.view.read_with(cx, |view, _| view.phones().unwrap().clone())
}

pub(crate) fn pass(cx: &mut VisualTestContext, time: Duration) {
    cx.run_until_parked();
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

fn step(h: &Harness, cx: &VisualTestContext) -> Step {
    phones(h, cx).read_with(cx, |phones, _| phones.adding().expect("the dialog is up").step.clone())
}

fn notes(h: &Harness, cx: &VisualTestContext) -> Option<String> {
    shown(h, cx).notes()
}

fn shown(h: &Harness, cx: &VisualTestContext) -> Shown {
    phones(h, cx).read_with(cx, |phones, _| phones.shown().clone())
}

fn other_sshd(host: &Host, port: &str) -> AppSettings {
    AppSettings {
        pairing_sshd: Some(PairingSshd {
            enabled: true,
            program: host.root.path().join("sshd-other").to_string_lossy().into_owned(),
            port: port.to_owned(),
            ..PairingSshd::default()
        }),
        ..AppSettings::default()
    }
}

fn row_ids(settings: AppSettings, shown: &Shown) -> Vec<String> {
    let snapshot = Snapshot {
        settings,
        ..Snapshot::default()
    };
    sections(&snapshot, shown)
        .into_iter()
        .flat_map(Section::into_rows)
        .map(|item| item.id)
        .collect()
}

#[test]
fn the_ssh_server_that_does_not_answer_shows_in_one_place() {
    let host = Host::new();
    let silent = Shown {
        unanswered: Some(Endpoint {
            address: "127.0.0.1".to_owned(),
            port: 22,
        }),
        ..Shown::default()
    };
    let system = row_ids(AppSettings::default(), &silent);
    assert_eq!(system[0], "settings-phones-remote-login");
    assert!(!system.iter().any(|id| id.starts_with("settings-phones-sshd-p")));
    let other = row_ids(other_sshd(&host, ""), &silent);
    assert!(!other.iter().any(|id| id == "settings-phones-remote-login"));
    assert!(other.iter().any(|id| id == "settings-phones-sshd-unanswered"));
}

#[test]
fn a_file_chooser_starts_beside_the_picked_file_else_at_the_usual_place() {
    let start = |path: &str| {
        let field = FileField {
            unset: "",
            choose: ("choose", ""),
            reset: ("reset", ""),
            change: |_| SettingsChange::PhonesUseTheme(true),
            directory: "usual",
        };
        let Control::Path { buttons, .. } = file_row("file", "File", path, &field).control else {
            panic!("a path row");
        };
        let Run::Choose { request, .. } = &buttons[0].run else {
            panic!("a chooser");
        };
        request.start.clone()
    };
    let gone = std::env::temp_dir().join("gone");
    assert_eq!(start(gone.join("sshd").to_str().unwrap()), Some(gone));
    for path in ["", "sshd"] {
        assert_eq!(start(path), Some("usual".into()), "{path:?}");
    }
}

#[test]
fn the_texts_read_as_sentences_dates_and_a_clock() {
    assert_eq!(sentence("the port must be 1 to 65535"), "The port must be 1 to 65535.");
    assert_eq!(sentence("Done."), "Done.");
    assert_eq!(paired_text("2026-12-05"), "Dec 5, 2026");
    for odd in ["2026-13-05", "2026-00-05", "yesterday"] {
        assert_eq!(paired_text(odd), odd);
    }
    assert_eq!(countdown(300), "5:00");
    assert_eq!(countdown(61), "1:01");
    assert_eq!(countdown(0), "0:00");
}

#[gpui_kit::test]
fn the_desk_is_installed_only_where_the_flag_is_set(cx: &mut TestAppContext) {
    for (value, available) in [(None, false), (Some("0"), false), (Some("1"), true)] {
        let env = value.map_or_else(MapEnv::new, |value| MapEnv::new().with(FLAG, value));
        cx.update(|cx| {
            install(&env, None, cx);
            assert_eq!(desk(cx).is_some(), available, "{value:?}");
        });
    }
}

#[gpui_kit::test]
fn a_silent_ssh_server_shows_until_it_answers(cx: &mut TestAppContext) {
    let host = Host::new();
    host.listening.store(false, Ordering::SeqCst);
    let (h, cx) = host.page(cx, AppSettings::default());
    bounds(cx, "settings-phones-remote-login");

    host.listening.store(true, Ordering::SeqCst);
    phones(&h, cx).update(cx, Phones::recheck);
    pass(cx, SETTLE);
    assert!(cx.debug_bounds("settings-phones-remote-login").is_none());
}

#[gpui_kit::test]
fn the_phones_show_before_the_ssh_server_is_asked(cx: &mut TestAppContext) {
    let unread = row_ids(AppSettings::default(), &Shown::default());
    assert!(
        !unread.iter().any(|id| id == "settings-phones-none"),
        "nothing is read yet"
    );

    let host = Host::new();
    host.listening.store(false, Ordering::SeqCst);
    let (h, cx) = host.page(cx, AppSettings::default());
    bounds(cx, "settings-phones-add");
    let line = format!(
        "restrict,pty {PHONE_KEY} ngterm-phone:{}:2026-12-01:Pocket\n",
        uuid::Uuid::nil()
    );
    std::fs::create_dir_all(host.keys_file().parent().unwrap()).unwrap();
    std::fs::write(host.keys_file(), line).unwrap();
    phones(&h, cx).update(cx, Phones::recheck);
    pass(cx, SETTLE / 2);
    let early = shown(&h, cx);
    assert_eq!((early.phones.unwrap().len(), early.unanswered), (1, None));
}

#[gpui_kit::test(iterations = 5)]
fn the_controls_below_the_list_keep_their_place_when_the_first_read_ends(cx: &mut TestAppContext) {
    let host = Host::new();
    cx.update(|cx| host.install(cx));
    let (h, cx) = harness_with(cx, other_sshd(&host, ""), host.desk.clone());
    // the read ends only when the executor runs
    h.view.update(cx, |view, cx| view.select(Tab::Phones, cx));
    assert_eq!(shown(&h, cx).phones, None);
    let port = bounds(cx, "settings-phones-sshd-port");
    assert!(cx.debug_bounds("settings-phones-none").is_none(), "nothing is read yet");

    while shown(&h, cx).phones.is_none() {
        assert_eq!(bounds(cx, "settings-phones-sshd-port"), port);
        assert!(cx.executor().tick());
    }
    pass(cx, SETTLE);
    bounds(cx, "settings-phones-none");
    assert_eq!(bounds(cx, "settings-phones-sshd-port"), port);
}

#[gpui_kit::test]
fn only_the_last_of_quick_edits_is_probed(cx: &mut TestAppContext) {
    let host = Host::new();
    host.listening.store(false, Ordering::SeqCst);
    let (h, cx) = host.page(cx, AppSettings::default());
    let page = phones(&h, cx);
    for port in ["2", "22", "222"] {
        let server = other_sshd(&host, port).pairing_sshd.unwrap();
        page.update(cx, |phones, cx| phones.select(server, cx));
        pass(cx, SETTLE / 2);
        assert_eq!(shown(&h, cx).unanswered, None, "{port} is not probed yet");
    }
    pass(cx, SETTLE);
    assert_eq!(shown(&h, cx).unanswered.unwrap().port, 222);
}

#[gpui_kit::test(iterations = 20)]
fn a_late_check_of_an_older_edit_is_dropped(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    phones(&h, cx).update(cx, |phones, cx| {
        for port in ["22x", "22"] {
            phones.select(other_sshd(&host, port).pairing_sshd.unwrap(), cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(shown(&h, cx).problem, None);
}

#[gpui_kit::test(iterations = 20)]
fn a_late_read_of_the_keys_file_is_dropped(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let page = phones(&h, cx);
    host.with_broken_keys_file(|| {
        page.update(cx, Phones::show);
        cx.run_until_parked();
    });
    page.update(cx, |phones, cx| {
        phones.recheck(cx);
        host.later(LIFETIME);
        phones.recheck(cx);
    });
    cx.run_until_parked();
    assert_eq!(notes(&h, cx), None, "the code that stayed is past its deadline");
}

#[gpui_kit::test]
fn typing_a_port_stores_it_and_a_bad_one_turns_add_phone_off(cx: &mut TestAppContext) {
    let host = Host::new();
    let (mut h, cx) = host.page(cx, other_sshd(&host, ""));
    click(cx, "settings-phones-sshd-port");
    cx.simulate_input("22x");
    h.settle(cx);
    assert_eq!(h.settings().pairing_sshd.as_ref().unwrap().port, "22x");
    bounds(cx, "settings-phones-sshd-problem");
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_none()));

    cx.simulate_keystrokes("backspace");
    h.settle(cx);
    assert_eq!(h.settings().pairing_sshd.as_ref().unwrap().port, "22");
    assert!(cx.debug_bounds("settings-phones-sshd-problem").is_none());
}

#[gpui_kit::test]
fn a_scanned_code_adds_the_phone_and_remove_takes_it_off(cx: &mut TestAppContext) {
    let host = Host::new();
    let (mut h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let Step::Issued(code, _) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert_eq!(
        (code.host.as_str(), code.port, code.confirm),
        ("box.tail.net", 22, false)
    );

    host.scan("Pocket");
    pass(cx, POLL);
    assert_eq!(step(&h, cx), Step::Added("Pocket".to_owned()));
    click(cx, "settings-phones-done");
    h.settle(cx);
    let listed = shown(&h, cx).phones.unwrap();
    assert_eq!(listed.len(), 1);

    let remove: &'static str = Box::leak(format!("settings-phones-remove-{}", listed[0].id).into_boxed_str());
    click(cx, remove);
    h.settle(cx);
    assert_eq!(shown(&h, cx).phones, Some(Vec::new()));
    assert_eq!(notes(&h, cx), None);
}

#[gpui_kit::test]
fn a_code_ends_at_its_deadline_and_a_new_one_replaces_it(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let first = host.codes();
    host.later(LIFETIME);
    pass(cx, POLL);
    assert_eq!(step(&h, cx), Step::Expired);
    assert!(host.codes().is_empty());

    click(cx, "settings-phones-renew");
    cx.run_until_parked();
    assert!(matches!(step(&h, cx), Step::Issued(..)));
    assert_eq!(host.codes().len(), 1);
    assert_ne!(host.codes(), first);
}

#[gpui_kit::test]
fn a_code_that_another_program_removed_is_closed(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    std::fs::write(host.keys_file(), "").unwrap();
    pass(cx, POLL);
    assert_eq!(step(&h, cx), Step::Closed);
}

#[gpui_kit::test]
fn the_address_shows_while_its_code_is_prepared(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    phones(&h, cx).update(cx, |phones, cx| phones.act(&Act::Add, cx));
    let width = |cx: &mut VisualTestContext| bounds(cx, "settings-phones-address").size.width;
    let empty = width(cx);
    while width(cx) == empty {
        assert!(cx.executor().tick());
        assert_eq!(step(&h, cx), Step::Preparing);
    }
}

#[gpui_kit::test]
fn another_address_gets_a_code_of_its_own(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let first = host.codes();
    let page = phones(&h, cx);
    page.update(cx, |phones, cx| {
        phones.adding.as_mut().unwrap().addresses = vec!["one".to_owned(), "two".to_owned()];
        phones.pick_address(1, cx);
        phones.pick_address(7, cx);
    });
    cx.run_until_parked();
    let Step::Issued(code, _) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert_eq!(code.host, "two");
    assert_eq!(host.codes().len(), 1);
    assert_ne!(host.codes(), first);
}

#[gpui_kit::test]
fn a_code_that_comes_after_the_end_of_its_attempt_is_removed_and_never_shown(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let page = phones(&h, cx);
    // with no code left to remove, the older attempt goes on to its invite
    let expire = |cx: &mut VisualTestContext| {
        host.later(LIFETIME);
        pass(cx, POLL);
        assert_eq!(step(&h, cx), Step::Expired);
    };
    expire(cx);
    page.update(cx, |phones, cx| {
        let adding = phones.adding.as_mut().unwrap();
        adding.addresses = vec!["older".to_owned(), "newer".to_owned()];
        phones.show(cx);
        phones.pick_address(1, cx);
    });
    cx.run_until_parked();
    let Step::Issued(code, _) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert_eq!(code.host, "newer");
    assert_eq!(host.codes().len(), 1);

    expire(cx);
    page.update(cx, |phones, cx| {
        phones.show(cx);
        phones.close(cx);
    });
    cx.run_until_parked();
    assert!(host.codes().is_empty(), "Cancel came before the code");
}

#[gpui_kit::test]
fn the_code_is_for_the_ssh_server_of_the_click(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, other_sshd(&host, "2222"));
    let page = phones(&h, cx);
    page.update(cx, |phones, cx| {
        phones.act(&Act::Add, cx);
        assert!(phones.adding().is_some(), "the dialog covers the page at once");
        phones.select(PairingSshd::default(), cx);
    });
    cx.run_until_parked();
    let Step::Issued(code, _) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert_eq!(code.port, 2222);
}

#[gpui_kit::test]
fn an_ssh_server_that_is_gone_at_the_click_shows_in_the_dialog_and_on_the_page(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, other_sshd(&host, ""));
    std::fs::remove_file(host.root.path().join("sshd-other")).unwrap();
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let Step::Refused(reason) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert_eq!(shown(&h, cx).problem, Some(reason));
    bounds(cx, "settings-phones-unconfirmed");
}

#[gpui_kit::test]
fn add_phone_behind_the_dialog_leaves_its_code(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    let page = phones(&h, cx);
    page.update(cx, |phones, cx| phones.act(&Act::Add, cx));
    cx.run_until_parked();
    let code = host.codes();
    assert_eq!(code.len(), 1);
    page.update(cx, |phones, cx| phones.act(&Act::Add, cx));
    cx.run_until_parked();
    assert_eq!(host.codes(), code);
    page.update(cx, Phones::close);
    cx.run_until_parked();
    assert!(host.codes().is_empty());
}

#[gpui_kit::test]
fn a_host_with_no_ssh_server_refuses_a_code(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    host.listening.store(false, Ordering::SeqCst);
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    bounds(cx, "settings-phones-unconfirmed");
    assert_eq!(
        step(&h, cx),
        Step::Refused("no ssh server answered at box.tail.net port 22".to_owned())
    );
}

#[gpui_kit::test]
fn cancel_escape_and_the_end_of_the_popup_remove_the_code(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    for close in ["cancel", "escape"] {
        click(cx, "settings-phones-add");
        cx.run_until_parked();
        assert_eq!(host.codes().len(), 1);
        if close == "cancel" {
            click(cx, "settings-phones-cancel");
        } else {
            cx.simulate_keystrokes("escape");
        }
        cx.run_until_parked();
        assert!(host.codes().is_empty(), "{close}");
        assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_none()));
    }
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    assert_eq!(host.codes().len(), 1);
    drop(h);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(host.codes().is_empty());
}

#[gpui_kit::test]
fn a_code_that_cannot_be_removed_stops_the_next_and_leaves_a_note(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let first = host.codes();
    host.with_broken_keys_file(|| {
        phones(&h, cx).update(cx, Phones::show);
        cx.run_until_parked();
    });
    let Step::Refused(reason) = step(&h, cx) else {
        panic!("{:?}", step(&h, cx));
    };
    assert!(reason.starts_with("a pairing code could not be removed"), "{reason}");
    let said = notes(&h, cx).expect("a note");
    assert!(said.ends_with(&sentence(&reason)), "{said}");
    assert_eq!(host.codes(), first);

    // the close tries it again
    phones(&h, cx).update(cx, Phones::close);
    cx.run_until_parked();
    assert!(host.codes().is_empty());
    assert_eq!(notes(&h, cx), None);
}

#[gpui_kit::test]
fn a_code_that_outlives_its_popup_shows_in_the_next_one_until_it_is_removed(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, popup) = host.page(cx, AppSettings::default());
    click(popup, "settings-phones-add");
    popup.run_until_parked();
    let code = host.codes();
    assert_eq!(code.len(), 1);
    host.with_broken_keys_file(|| {
        drop(h);
        popup.update(|window, _| window.remove_window());
        popup.run_until_parked();
    });
    assert_eq!(host.codes(), code);

    let (h, cx) = host.page(cx, AppSettings::default());
    let note = notes(&h, cx).expect("a note");
    assert!(note.starts_with("A pairing code could not be removed ("), "{note}");
    bounds(cx, "settings-phones-note");
    pass(cx, POLL);
    assert!(host.codes().is_empty(), "the app tries again with no popup of the code");
    assert_eq!(notes(&h, cx), None);
}

#[gpui_kit::test]
fn a_removal_that_fails_after_the_next_popup_opened_shows_there(cx: &mut TestAppContext) {
    let host = Host::new();
    let (first, popup) = host.page(cx, AppSettings::default());
    click(popup, "settings-phones-add");
    popup.run_until_parked();
    let (next, cx) = host.page(cx, AppSettings::default());
    assert_eq!(notes(&next, cx), None);
    host.with_broken_keys_file(|| {
        phones(&first, cx).update(cx, Phones::close);
        cx.run_until_parked();
    });
    let note = notes(&next, cx).expect("a note");
    assert!(note.contains("A pairing code could not be removed ("), "{note}");
}

#[gpui_kit::test]
fn the_tries_to_remove_a_code_end_when_it_expires(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let code = host.codes();
    assert_eq!(code.len(), 1);
    host.with_broken_keys_file(|| {
        phones(&h, cx).update(cx, Phones::close);
        cx.run_until_parked();
        host.later(LIFETIME);
        pass(cx, POLL);
    });
    let note = notes(&h, cx).expect("the file cannot be read");
    assert!(!note.contains("pairing code"), "{note}");
    pass(cx, POLL);
    assert_eq!(host.codes(), code, "sshd refuses the row, so it can stay");
}

#[gpui_kit::test]
fn a_phone_that_was_faster_than_the_end_of_its_code_is_listed(cx: &mut TestAppContext) {
    for end in [Phones::close, |phones: &mut Phones, cx: &mut Context<Phones>| {
        phones.adding.as_mut().unwrap().addresses = vec!["one".to_owned(), "two".to_owned()];
        phones.pick_address(1, cx);
    }] {
        let host = Host::new();
        let (h, cx) = host.page(cx, AppSettings::default());
        click(cx, "settings-phones-add");
        cx.run_until_parked();
        host.scan("Pocket");
        phones(&h, cx).update(cx, end);
        cx.run_until_parked();
        assert_eq!(shown(&h, cx).phones.unwrap().len(), 1);
    }
}

#[gpui_kit::test]
fn the_same_file_picked_again_after_its_repair_is_taken(cx: &mut TestAppContext) {
    let host = Host::new();
    let mut settings = other_sshd(&host, "");
    let program = host.root.path().join("repaired").to_string_lossy().into_owned();
    settings.pairing_sshd.as_mut().unwrap().program.clone_from(&program);
    let (mut h, cx) = host.page(cx, settings);
    bounds(cx, "settings-phones-sshd-problem");

    ngterm_host::fakes::write_executable(Path::new(&program), "").unwrap();
    let edits = h.view.read_with(cx, |view, _| view.edits().clone());
    let pick = SettingsChange::PairingSshd(PairingSshdChange::Program(program));
    cx.update(|_, cx| edits.picked(pick, cx));
    h.settle(cx);
    assert!(cx.debug_bounds("settings-phones-sshd-problem").is_none());
}

#[gpui_kit::test]
fn a_keys_file_that_cannot_be_read_says_so_in_the_note(cx: &mut TestAppContext) {
    let host = Host::new();
    std::fs::create_dir_all(host.keys_file()).unwrap();
    let (h, cx) = host.page(cx, AppSettings::default());
    let note = notes(&h, cx).expect("a note");
    assert!(note.starts_with("Cannot read ") && note.ends_with('.'), "{note}");
    bounds(cx, "settings-phones-note");
    bounds(cx, "settings-phones-unread");
    assert!(cx.debug_bounds("settings-phones-none").is_none());
}

#[gpui_kit::test]
fn the_row_with_no_phone_says_what_the_last_read_found(cx: &mut TestAppContext) {
    let row = |h: &Harness, cx: &VisualTestContext| super::phones(&shown(h, cx)).remove(0).title;
    let host = Host::new();
    cx.update(|cx| host.install(cx));
    let (h, cx) = harness_with(cx, AppSettings::default(), host.desk.clone());
    h.view.update(cx, |view, cx| view.select(Tab::Phones, cx));
    assert_eq!(row(&h, cx), "Looking for phones…");
    cx.run_until_parked();
    assert_eq!(row(&h, cx), "No phones");

    std::fs::create_dir_all(host.keys_file()).unwrap();
    phones(&h, cx).update(cx, Phones::recheck);
    cx.run_until_parked();
    assert_eq!(row(&h, cx), "The phones could not be read");

    std::fs::remove_dir(host.keys_file()).unwrap();
    phones(&h, cx).update(cx, Phones::recheck);
    cx.run_until_parked();
    assert_eq!(row(&h, cx), "No phones");
}

#[gpui_kit::test]
fn the_sharing_settings_open_by_their_link(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    phones(&h, cx).update(cx, |phones, cx| phones.act(&Act::OpenSharing, cx));
    assert!(cx.opened_url().is_some_and(|url| url.contains("Sharing-Settings")));
}
