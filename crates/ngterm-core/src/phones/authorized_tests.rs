use std::fs;
use std::path::Path;
use std::sync::Mutex;

use uuid::Uuid;

use super::*;
use crate::phones::invite::{Seed, tests::PUBLIC_KEY};

pub(crate) const BLOB1: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBB0YWn5nI3/jcOIN+av2gXa399urzWd1fBZRbanwNs2n2UVPMidCTr3W5gIQZZTSQXcqNM7FLTukswiL2udTvGI=";
pub(crate) const BLOB2: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBM5WeA4dtj5H4TbeSx+FRmhKUls9WK/PlvaiY8nGm3v48YqWoCW3ObHMW+/kQ2VYQT5aSH0epkUm2DkjKLIhEFQ=";
pub(in crate::phones) const ED25519_BLOB: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
const OPTIONS: &str = r#"restrict,pty,port-forwarding,permitopen="localhost:*",permitopen="127.0.0.1:*",permitopen="[::1]:*",permitlisten="localhost:*",permitlisten="127.0.0.1:*",permitlisten="[::1]:*""#;
const DAY: i64 = 1_796_131_200;
const REDEEMER: &str = "/opt/ngterm/bin/ngtermctl";
const FOREIGN_ID: &str = "11111111-2222-3333-4444-555555555555";

/// Installs the key `blob` in the file of `phones`, as a pairing does, and returns the phone's id.
pub(crate) fn pair(phones: &AuthorizedPhones, blob: &str, name: &str) -> Uuid {
    let invite = invite(DAY + 300);
    phones.add_invite(&invite, REDEEMER, false, DAY).unwrap();
    let digits = || "482913".to_owned();
    added(phones.redeem(invite.id, &key(blob), name, || DAY, digits).unwrap()).id
}

struct Home {
    #[cfg_attr(windows, expect(dead_code, reason = "keeps the directory until the test ends"))]
    root: tempfile::TempDir,
    phones: AuthorizedPhones,
}

impl Home {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let phones = AuthorizedPhones::new(root.path().join("home/.ssh/authorized_keys"));
        Self { root, phones }
    }

    /// A home whose keys file holds `text`.
    fn with(text: impl AsRef<[u8]>) -> Self {
        let home = Self::new();
        fs::create_dir_all(home.directory()).unwrap();
        home.write(text);
        home
    }

    fn directory(&self) -> &Path {
        self.phones.file().parent().unwrap()
    }

    fn write(&self, text: impl AsRef<[u8]>) {
        fs::write(self.phones.file(), text).unwrap();
    }

    fn text(&self) -> String {
        fs::read_to_string(self.phones.file()).unwrap()
    }

    fn invite(&self, confirm: bool) -> Uuid {
        let invite = invite(DAY + 300);
        self.phones.add_invite(&invite, REDEEMER, confirm, DAY).unwrap();
        invite.id
    }

    fn redeem(&self, id: Uuid, blob: &str, name: &str, now: i64) -> Result<Addition, Failure> {
        self.phones.redeem(id, &key(blob), name, || now, || "482913".to_owned())
    }

    fn add(&self, blob: &str, name: &str) -> Result<Addition, Failure> {
        self.redeem(self.invite(false), blob, name, DAY)
    }

    fn added(&self, blob: &str, name: &str) -> AuthorizedPhone {
        added(self.add(blob, name).unwrap())
    }

    fn request(&self, now: i64) -> PendingPhone {
        match self.redeem(self.invite(true), BLOB1, "Pocket", now) {
            Ok(Addition::AwaitingConfirmation(pending)) => pending,
            other => panic!("{other:?}"),
        }
    }
}

pub(crate) fn key(blob: &str) -> PhoneKey {
    let kind = if blob == ED25519_BLOB {
        "ssh-ed25519"
    } else {
        "ecdsa-sha2-nistp256"
    };
    PhoneKey::parse(&format!("{kind} {blob} a-phone")).unwrap()
}

fn invite(expires: i64) -> PairingInvite {
    PairingInvite {
        id: Uuid::new_v4(),
        seed: Seed::new([1; 32]),
        public_key: PUBLIC_KEY.to_owned(),
        expires,
    }
}

fn added(addition: Addition) -> AuthorizedPhone {
    match addition {
        Addition::Added(phone) => phone,
        other => panic!("{other:?}"),
    }
}

fn line(options: &str, blob: &str, phone: &AuthorizedPhone) -> String {
    format!(
        "{options} ecdsa-sha2-nistp256 {blob} ngterm-phone:{}:{}:{}\n",
        phone.id, phone.paired, phone.name
    )
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[test]
fn a_first_phone_gets_one_restricted_line() {
    let home = Home::new();
    let phone = home.added(BLOB1, "Eugene's phone");
    assert_eq!(phone.name, "Eugenesphone");
    assert_eq!(home.text(), line(OPTIONS, BLOB1, &phone));
    assert_eq!(home.phones.list(), Ok(vec![phone]));
}

#[cfg(unix)]
#[test]
fn a_new_directory_and_file_are_private() {
    let home = Home::new();
    home.added(BLOB1, "phone");
    assert_eq!(mode(home.directory()), 0o700);
    assert_eq!(mode(home.phones.file()), 0o600);
    assert_eq!(mode(&keys_file::lock_path(home.phones.file())), 0o600);
}

#[cfg(windows)]
#[test]
fn a_new_directory_and_file_are_private() {
    use crate::owner_only::{owner_only_sddl_of_current_user, sddl_of};
    let home = Home::new();
    home.added(BLOB1, "phone");
    for (path, directory) in [(home.directory(), true), (home.phones.file(), false)] {
        assert_eq!(
            sddl_of(path).unwrap(),
            owner_only_sddl_of_current_user(directory).unwrap()
        );
    }
}

#[cfg(windows)]
#[test]
fn the_file_of_the_administrators_is_theirs_and_systems_alone() {
    use crate::phones::host_identity::ADMINISTRATORS_KEYS;
    let root = tempfile::tempdir().unwrap();
    let phones = AuthorizedPhones::new(root.path().join(ADMINISTRATORS_KEYS));
    let written = phones.add_invite(&invite(DAY + 300), REDEEMER, false, DAY);
    if crate::pipe_security::current_process_is_elevated().unwrap() {
        written.unwrap();
        assert_eq!(
            crate::owner_only::sddl_of(phones.file()).unwrap(),
            "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)"
        );
    } else {
        assert!(written.unwrap_err().to_string().starts_with("cannot write "));
        assert!(!phones.file().exists());
    }
}

#[test]
fn an_ed25519_phone_is_listed_and_removed_as_a_p256_one() {
    let home = Home::new();
    let phone = home.added(ED25519_BLOB, "Pixel");
    assert!(
        home.text()
            .contains(&format!(" ssh-ed25519 {ED25519_BLOB} ngterm-phone:"))
    );
    assert_eq!(home.phones.list(), Ok(vec![phone.clone()]));
    assert_eq!(home.phones.remove(phone.id).unwrap().unwrap().phone, phone);
}

#[test]
fn other_lines_keep_every_byte_with_crlf_and_invalid_utf8() {
    let mut original = b"# keys\r\nssh-ed25519 AAAA x\r\n\n  \n\xff\xfe\n".to_vec();
    original.extend(format!("command=\"echo a b\" ssh-ed25519 {PUBLIC_KEY} x").bytes());
    let home = Home::with(&original);

    let phone = home.added(BLOB1, "phone");
    original.push(b'\n');
    let mut expected = original.clone();
    expected.extend(line(OPTIONS, BLOB1, &phone).bytes());
    assert_eq!(fs::read(home.phones.file()).unwrap(), expected);

    home.phones.remove(phone.id).unwrap();
    assert_eq!(fs::read(home.phones.file()).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn a_file_keeps_its_mode() {
    let home = Home::with("ssh-ed25519 AAAA x\n");
    let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o400);
    fs::set_permissions(home.phones.file(), read_only).unwrap();
    home.added(BLOB1, "phone");
    assert_eq!(mode(home.phones.file()), 0o400);
}

#[test]
fn a_change_lands_while_a_reader_has_the_file_open() {
    let home = Home::with("# mine\n");
    let reader = fs::File::open(home.phones.file()).unwrap();
    let phone = home.added(BLOB1, "phone");
    assert_eq!(home.text(), format!("# mine\n{}", line(OPTIONS, BLOB1, &phone)));
    assert_eq!(std::io::read_to_string(reader).unwrap(), "# mine\n");
}

/// The keys file and its lock.
fn files_beside_the_keys(home: &Home) -> usize {
    fs::read_dir(home.directory()).unwrap().count()
}

#[test]
fn a_line_that_another_program_writes_during_a_change_stays() {
    let home = Home::with("# mine\n");
    let id = home.invite(false);
    let foreign = format!("{}ssh-ed25519 AAAA other\n", home.text());
    let meanwhile = || {
        home.write(&foreign);
        DAY
    };
    let refused = home.phones.redeem(id, &key(BLOB1), "phone", meanwhile, random_digits);
    let target = home.phones.file().canonicalize().unwrap();
    assert_eq!(refused, Err(Failure::ChangedMeanwhile(target)));
    assert_eq!(home.text(), foreign);
    assert_eq!(files_beside_the_keys(&home), 2);

    let phone = added(home.redeem(id, BLOB1, "phone", DAY).unwrap());
    assert_eq!(
        home.text(),
        format!("# mine\n{}ssh-ed25519 AAAA other\n", line(OPTIONS, BLOB1, &phone))
    );
}

#[cfg(windows)]
#[test]
fn a_replacement_that_fails_leaves_no_file_behind() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let home = Home::with("# mine\n");
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(home.phones.file())
        .unwrap();
    let failed = home.phones.add_invite(&invite(DAY + 300), REDEEMER, false, DAY);
    let failed = failed.unwrap_err().to_string();
    assert!(failed.starts_with("cannot replace "), "{failed}");
    drop(reader);
    assert_eq!(home.text(), "# mine\n");
    assert_eq!(files_beside_the_keys(&home), 2);
}

#[test]
fn removing_the_only_line_leaves_an_empty_file() {
    let home = Home::new();
    let phone = home.added(BLOB1, "phone");
    let removal = Removal {
        phone: phone.clone(),
        key_remains_elsewhere: false,
    };
    assert_eq!(home.phones.remove(phone.id), Ok(Some(removal)));
    assert_eq!(home.text(), "");
    assert_eq!(home.phones.remove(phone.id), Ok(None));
}

#[test]
fn the_same_key_twice_keeps_one_entry_and_uses_the_invite_up() {
    let home = Home::new();
    let first = home.added(BLOB1, "phone");
    for confirm in [false, true] {
        let id = home.invite(confirm);
        assert_eq!(
            home.redeem(id, BLOB1, "renamed", DAY),
            Ok(Addition::AlreadyAdded(first.clone()))
        );
        assert_eq!(home.phones.invite_state(id), Ok(InviteState::Gone));
    }
    assert_eq!(home.text(), line(OPTIONS, BLOB1, &first));
}

#[test]
fn a_key_on_another_programs_line_is_refused_in_either_order_and_the_code_ends() {
    let foreign = [
        format!("from=\"10.0.0.1\" ecdsa-sha2-nistp256 {BLOB1} mine\n"),
        format!("ecdsa-sha2-nistp256 {BLOB1}\n"),
        format!("command=\"a \\\\\" b\"\tecdsa-sha2-nistp256\t{BLOB1}\r\n"),
    ];
    for foreign in foreign {
        let home = Home::with(&foreign);
        let id = home.invite(false);
        assert_eq!(home.redeem(id, BLOB1, "phone", DAY), Err(Failure::KeyAddedElsewhere));
        assert_eq!(home.text(), foreign);
        assert_eq!(home.phones.invite_state(id), Ok(InviteState::Gone));

        let home = Home::new();
        home.added(BLOB1, "phone");
        let both = home.text() + &foreign;
        home.write(&both);
        assert_eq!(home.add(BLOB1, "phone"), Err(Failure::KeyAddedElsewhere));
        assert_eq!(home.text(), both);
    }
}

#[test]
fn a_phone_cannot_pair_with_the_key_of_its_own_code() {
    let home = Home::new();
    let sent = PhoneKey::parse(&format!("ssh-ed25519 {PUBLIC_KEY}")).unwrap();
    let id = home.invite(false);
    let redeemed = home.phones.redeem(id, &sent, "phone", || DAY, random_digits);
    assert_eq!(redeemed, Err(Failure::KeyAddedElsewhere));
    assert_eq!(home.text(), "");
}

#[test]
fn removing_an_entry_whose_key_is_also_on_another_line_says_so() {
    let home = Home::new();
    let phone = home.added(BLOB1, "phone");
    let foreign = format!("ecdsa-sha2-nistp256 {BLOB1} mine\n");
    home.write(home.text() + &foreign);
    assert!(home.phones.remove(phone.id).unwrap().unwrap().key_remains_elsewhere);
    assert_eq!(home.text(), foreign);
}

#[test]
fn removing_a_last_entry_with_no_line_feed_keeps_the_one_before_it() {
    let home = Home::new();
    let phone = home.added(BLOB1, "phone");
    home.write(format!("ssh-ed25519 AAAA x\n{}", home.text().trim_end()));
    home.phones.remove(phone.id).unwrap();
    assert_eq!(home.text(), "ssh-ed25519 AAAA x\n");
}

#[test]
fn a_line_that_only_holds_the_marker_is_never_listed_removed_or_upgraded() {
    let marker = format!("ngterm-phone:{FOREIGN_ID}:2026-12-01:x");
    for line in [
        format!("restrict,pty ecdsa-sha2-nistp256 {BLOB2} ngterm-phone:not-a-uuid:2026-12-01:x"),
        format!("restrict,pty ecdsa-sha2-nistp256 {BLOB2} ngterm-phone:{FOREIGN_ID}:yesterday:x"),
        format!("restrict,pty ecdsa-sha2-nistp256 {BLOB2} ngterm-phone:{FOREIGN_ID}:2026-12-01:"),
        format!("restrict,pty,port-forwarding ecdsa-sha2-nistp256 {BLOB2} {marker}"),
        format!("ecdsa-sha2-nistp256 {BLOB2} {marker}"),
        format!("restrict,pty ecdsa-sha2-nistp256 {BLOB2} {marker} extra"),
        format!("restrict,pty ecdsa-sha2-nistp256 {BLOB2} agterm-phone:{FOREIGN_ID}:2026-12-01:x"),
        format!("# restrict,pty ecdsa-sha2-nistp256 {BLOB2} {marker}"),
    ] {
        let home = Home::with(line.clone() + "\n");
        assert_eq!(home.phones.list(), Ok(Vec::new()), "{line}");
        assert_eq!(home.phones.remove(FOREIGN_ID.parse().unwrap()), Ok(None));
        assert_eq!(home.phones.upgrade(&key(BLOB2)), Ok(None));
        assert_eq!(home.text(), line + "\n");
    }
}

#[test]
fn only_a_phone_ngterm_installed_counts_as_paired() {
    let home = Home::new();
    let paired = || AuthorizedPhones::any_paired(home.phones.file().to_owned());
    assert!(!paired());
    fs::create_dir_all(home.directory()).unwrap();
    home.write(format!("ssh-ed25519 {ED25519_BLOB} ngterm-phone:x\n"));
    assert!(!paired());
    home.added(BLOB1, "Pocket");
    assert!(paired());
}

#[test]
fn reads_and_changes_of_a_missing_file_create_nothing() {
    let home = Home::new();
    let id = Uuid::new_v4();
    assert_eq!(home.phones.list(), Ok(Vec::new()));
    assert_eq!(home.phones.remove(id), Ok(None));
    assert_eq!(home.phones.upgrade(&key(BLOB1)), Ok(None));
    assert_eq!(home.phones.remove_invite(id), Ok(false));
    assert_eq!(home.phones.decline(id), Ok(false));
    assert_eq!(home.phones.invite_state(id), Ok(InviteState::Gone));
    assert_eq!(home.redeem(id, BLOB1, "phone", DAY), Err(Failure::NoInvite));
    assert_eq!(home.phones.confirm(id, || DAY), Err(Failure::ConfirmationEnded));
    assert!(!home.directory().exists());
}

#[test]
fn an_upgrade_gives_an_older_line_todays_options_and_keeps_every_other_byte() {
    let phone = AuthorizedPhone {
        id: FOREIGN_ID.parse().unwrap(),
        paired: "2026-12-01".to_owned(),
        name: "Pocket".to_owned(),
    };
    let around = |options| {
        format!(
            "# restrict,pty\n\t{}ssh-ed25519 AAAA restrict,pty\r\n",
            line(options, BLOB1, &phone)
        )
    };
    let home = Home::with(around("restrict,pty"));
    assert_eq!(home.phones.list(), Ok(vec![phone.clone()]));
    assert_eq!(home.phones.upgrade(&key(BLOB2)), Ok(None));
    assert_eq!(home.phones.upgrade(&key(BLOB1)), Ok(Some(Upgrade::Changed)));
    assert_eq!(home.text(), around(OPTIONS));
    assert_eq!(home.phones.upgrade(&key(BLOB1)), Ok(Some(Upgrade::Current)));
    assert_eq!(home.phones.list(), Ok(vec![phone]));
}

#[cfg(unix)]
#[test]
fn a_linked_file_is_edited_in_its_target_and_stays_a_link() {
    let home = Home::new();
    let target = home.root.path().join("dotfiles/authorized_keys");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "ssh-ed25519 AAAA x\n").unwrap();
    fs::create_dir_all(home.directory()).unwrap();
    link(&target, home.phones.file());

    home.added(BLOB1, "phone");

    assert_eq!(fs::read_link(home.phones.file()).unwrap(), target);
    assert!(fs::read_to_string(&target).unwrap().contains(BLOB1));
}

#[cfg(unix)]
#[test]
fn a_first_phone_through_a_linked_directory_creates_the_file_in_its_target() {
    let home = Home::new();
    let real = home.root.path().join("dotfiles/ssh");
    fs::create_dir_all(&real).unwrap();
    fs::create_dir_all(home.directory().parent().unwrap()).unwrap();
    link(&real, home.directory());
    home.added(BLOB1, "phone");
    assert!(real.join("authorized_keys").is_file());
}

#[cfg(unix)]
#[test]
fn a_link_to_nothing_is_refused_and_left_as_it_is() {
    let home = Home::new();
    let missing = home.root.path().join("gone/authorized_keys");
    fs::create_dir_all(home.directory()).unwrap();
    link(&missing, home.phones.file());
    let refusal = home.phones.add_invite(&invite(DAY + 300), REDEEMER, false, DAY);
    assert_eq!(refusal, Err(Failure::DanglingLink(home.phones.file().to_owned())));
    assert_eq!(fs::read_link(home.phones.file()).unwrap(), missing);
    assert!(!missing.exists());
}

/// A file this user does not own: `/etc/hosts` is root's, so root gives one of its own away.
#[cfg(unix)]
fn foreign_file(root: &Path) -> std::path::PathBuf {
    // SAFETY: `geteuid` takes nothing and cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        return "/etc/hosts".into();
    }
    let path = root.join("foreign");
    fs::write(&path, "x\n").unwrap();
    std::os::unix::fs::chown(&path, Some(65534), Some(65534)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn a_target_of_another_user_is_refused() {
    let home = Home::new();
    let foreign = foreign_file(home.root.path());
    let before = fs::read(&foreign).unwrap();
    fs::create_dir_all(home.directory()).unwrap();
    link(&foreign, home.phones.file());
    let refusal = home.phones.add_invite(&invite(DAY + 300), REDEEMER, false, DAY);
    assert_eq!(refusal, Err(Failure::NotOwned(foreign.canonicalize().unwrap())));
    assert_eq!(fs::read(&foreign).unwrap(), before);
}

#[test]
fn a_directory_in_place_of_the_file_says_what_failed() {
    let home = Home::new();
    fs::create_dir_all(home.phones.file()).unwrap();
    let Err(Failure::Io(text)) = home.phones.list() else {
        panic!("a directory has no lines");
    };
    assert!(text.starts_with("cannot read "), "{text}");
}

#[test]
fn a_name_that_cleans_to_nothing_is_refused() {
    let home = Home::new();
    assert_eq!(home.add(BLOB1, " '\"\t "), Err(Failure::EmptyName));
}

#[test]
fn writers_at_the_same_time_all_land() {
    let home = Home::with("ssh-ed25519 AAAA x\n");
    std::thread::scope(|scope| {
        for (blob, name) in [(BLOB1, "p0"), (BLOB2, "p1"), (ED25519_BLOB, "p2")] {
            let home = &home;
            scope.spawn(move || home.added(blob, name));
        }
    });
    let mut names: Vec<_> = home
        .phones
        .list()
        .unwrap()
        .into_iter()
        .map(|phone| phone.name)
        .collect();
    names.sort();
    assert_eq!(names, ["p0", "p1", "p2"]);
    assert!(home.text().starts_with("ssh-ed25519 AAAA x\n"));
}

#[test]
fn an_invite_row_runs_only_redeem_until_it_expires() {
    let home = Home::new();
    let id = home.invite(false);
    assert_eq!(
        home.text(),
        format!(
            "restrict,command=\"'{REDEEMER}' phone redeem {id}\",expiry-time=\"20261201132500Z\" ssh-ed25519 \
             {PUBLIC_KEY} ngterm-pairing:{id}:{}\n",
            DAY + 300
        )
    );
    assert_eq!(home.phones.list(), Ok(Vec::new()));
}

#[test]
fn a_redeemer_the_row_cannot_name_creates_nothing() {
    let home = Home::new();
    let refusal = home.phones.add_invite(&invite(DAY), "/a'b/ngtermctl", false, DAY);
    assert_eq!(
        refusal,
        Err(Failure::Io(
            "cannot use /a'b/ngtermctl in an authorized_keys command".to_owned()
        ))
    );
    assert!(!home.directory().exists());
}

#[test]
fn a_redeem_puts_the_phone_in_the_place_of_its_invite() {
    let home = Home::with("ssh-ed25519 AAAA first\n");
    let id = home.invite(false);
    assert_eq!(home.phones.invite_state(id), Ok(InviteState::Pending));
    home.write(home.text() + "ssh-ed25519 BBBB last\n");
    let phone = added(home.redeem(id, BLOB1, "Pocket", DAY + 60).unwrap());
    assert_eq!((phone.id, phone.name.as_str()), (id, "Pocket"));
    let entry = line(OPTIONS, BLOB1, &phone);
    assert_eq!(
        home.text(),
        format!("ssh-ed25519 AAAA first\n{entry}ssh-ed25519 BBBB last\n")
    );
    assert_eq!(home.phones.invite_state(id), Ok(InviteState::Added(phone)));
}

#[test]
fn an_invite_works_one_time() {
    let home = Home::new();
    let id = home.invite(false);
    home.redeem(id, BLOB1, "a", DAY).unwrap();
    let before = home.text();
    assert_eq!(home.redeem(id, BLOB2, "b", DAY), Err(Failure::NoInvite));
    assert_eq!(home.text(), before);
}

#[test]
fn two_redeems_of_one_invite_at_the_same_time_add_one_phone() {
    let home = Home::new();
    let id = home.invite(false);
    let outcomes = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for blob in [BLOB1, BLOB2] {
            let (home, outcomes) = (&home, &outcomes);
            scope.spawn(move || outcomes.lock().unwrap().push(home.redeem(id, blob, "p", DAY).is_ok()));
        }
    });
    let mut outcomes = outcomes.into_inner().unwrap();
    outcomes.sort_unstable();
    assert_eq!(outcomes, [false, true]);
    assert_eq!(home.phones.list().unwrap().len(), 1);
}

#[test]
fn an_expired_invite_adds_nothing_and_goes() {
    let home = Home::with("ssh-ed25519 AAAA mine\n");
    let id = home.invite(false);
    assert_eq!(home.redeem(id, BLOB1, "a", DAY + 300), Err(Failure::InviteExpired));
    assert_eq!(home.text(), "ssh-ed25519 AAAA mine\n");
}

#[test]
fn a_new_invite_drops_expired_rows_and_a_cancel_takes_only_its_own() {
    let home = Home::new();
    let add = |expires, now| {
        let invite = invite(expires);
        home.phones.add_invite(&invite, REDEEMER, false, now).unwrap();
        invite.id
    };
    let request = home.request(DAY - 110);
    let (stale, kept, fresh) = (add(DAY + 10, DAY), add(DAY + 900, DAY), add(DAY + 600, DAY + 20));
    let holds = |id: Uuid| home.text().contains(&id.to_string());
    assert!(!holds(request.id) && !holds(stale) && holds(kept) && holds(fresh));
    assert_eq!(home.phones.remove_invite(fresh), Ok(true));
    assert_eq!(home.phones.remove_invite(fresh), Ok(false));
    assert!(holds(kept) && !holds(fresh));
}

#[test]
fn a_row_like_an_invite_that_ngterm_did_not_write_stays() {
    let id = Uuid::new_v4();
    let marker = format!("ngterm-pairing:{id}:1");
    let other = Uuid::new_v4();
    let rows = [
        format!("ssh-ed25519 {PUBLIC_KEY} {marker}\n"),
        format!("restrict,command=\"/bin/sh\" ssh-ed25519 {PUBLIC_KEY} {marker}\n"),
        format!(
            "restrict,command=\"'{REDEEMER}' phone redeem {other}\",expiry-time=\"20000101000000Z\" ssh-ed25519 \
             {PUBLIC_KEY} {marker}\n"
        ),
        format!(
            "restrict,command=\"'{REDEEMER}' phone redeem {id}\",expiry-time=\"20000101000000Z\" ssh-ed25519 \
             {PUBLIC_KEY} {marker}:maybe\n"
        ),
        format!("#ngterm-confirm:{id}:1:12345x ecdsa-sha2-nistp256 {BLOB1} name\n"),
        format!("#ngterm-confirm:{id}:1 ecdsa-sha2-nistp256 {BLOB1} name\n"),
    ]
    .concat();
    let home = Home::with(&rows);
    home.invite(false);
    assert_eq!(home.phones.remove_invite(id), Ok(false));
    assert_eq!(home.phones.decline(id), Ok(false));
    assert_eq!(home.phones.invite_state(id), Ok(InviteState::Gone));
    assert!(home.text().starts_with(&rows));
}

#[test]
fn a_redeem_reads_the_clock_only_while_it_holds_the_lock() {
    let home = Home::new();
    let id = home.invite(false);
    let mut locked = false;
    let clock = || {
        let lock = fs::File::open(keys_file::lock_path(home.phones.file())).unwrap();
        locked = matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock));
        DAY + 301
    };
    let redeemed = home.phones.redeem(id, &key(BLOB1), "a", clock, random_digits);
    assert_eq!(redeemed, Err(Failure::InviteExpired));
    assert!(locked);
}

#[test]
fn a_request_is_a_comment_sshd_ignores() {
    let home = Home::new();
    let pending = home.request(DAY + 60);
    let expires = DAY + 60 + CONFIRM_WINDOW;
    assert_eq!((pending.digits.as_str(), pending.expires), ("482913", expires));
    assert_eq!(
        home.text(),
        format!(
            "#ngterm-confirm:{}:{expires}:482913 ecdsa-sha2-nistp256 {BLOB1} Pocket\n",
            pending.id
        )
    );
    assert_eq!(home.phones.list(), Ok(Vec::new()));
    assert_eq!(
        home.phones.invite_state(pending.id),
        Ok(InviteState::Confirming(pending.clone()))
    );
    assert_eq!(
        home.phones.confirmation(pending.id, &key(BLOB1)),
        Ok(Confirmation::Waiting(pending))
    );
}

#[test]
fn a_confirm_turns_the_request_into_the_phone() {
    let home = Home::new();
    let id = home.request(DAY).id;
    let phone = added(home.phones.confirm(id, || DAY + 30).unwrap());
    assert_eq!(phone.id, id);
    assert_eq!(home.text(), line(OPTIONS, BLOB1, &phone));
    assert_eq!(
        home.phones.confirmation(id, &key(BLOB1)),
        Ok(Confirmation::Added(phone))
    );
    assert_eq!(home.phones.decline(id), Ok(false));
}

#[test]
fn a_name_that_starts_with_a_combining_mark_stays_listed_and_removable() {
    let home = Home::new();
    let name = "\u{301}Pocket";
    let first = home.added(BLOB1, name);
    let id = home.invite(true);
    home.redeem(id, BLOB2, name, DAY).unwrap();
    let second = added(home.phones.confirm(id, || DAY).unwrap());
    assert_eq!((first.name.as_str(), second.name.as_str()), (name, name));
    assert_eq!(home.phones.list(), Ok(vec![first.clone(), second.clone()]));
    for phone in [first, second] {
        assert_eq!(home.phones.remove(phone.id).unwrap().unwrap().phone, phone);
    }
}

#[test]
fn a_decline_ends_the_request() {
    let home = Home::with("ssh-ed25519 AAAA mine\n");
    let id = home.request(DAY).id;
    assert_eq!(home.phones.decline(id), Ok(true));
    assert_eq!(home.text(), "ssh-ed25519 AAAA mine\n");
    assert_eq!(home.phones.confirmation(id, &key(BLOB1)), Ok(Confirmation::Ended));
    assert_eq!(home.phones.confirm(id, || DAY), Err(Failure::ConfirmationEnded));
}

#[test]
fn a_confirm_past_the_deadline_adds_nothing() {
    let home = Home::new();
    let pending = home.request(DAY);
    let refused = home.phones.confirm(pending.id, || pending.expires);
    assert_eq!(refused, Err(Failure::ConfirmationExpired));
    assert_eq!(home.text(), "");
}

#[test]
fn a_key_that_ngterm_adds_while_its_request_waits_keeps_that_entry() {
    let home = Home::new();
    let id = home.request(DAY).id;
    let other = home.added(BLOB1, "Other");
    assert_eq!(
        home.phones.confirm(id, || DAY),
        Ok(Addition::AlreadyAdded(other.clone()))
    );
    assert_eq!(home.phones.list(), Ok(vec![other.clone()]));
    assert_eq!(
        home.phones.confirmation(id, &key(BLOB1)),
        Ok(Confirmation::AlreadyAdded(other))
    );
}

#[test]
fn a_key_that_reaches_another_line_while_its_request_waits_ends_it() {
    let home = Home::new();
    let id = home.request(DAY).id;
    let foreign = format!("ecdsa-sha2-nistp256 {BLOB1} mine\n");
    home.write(home.text() + &foreign);
    assert_eq!(home.phones.confirm(id, || DAY), Err(Failure::KeyAddedElsewhere));
    assert_eq!(home.text(), foreign);
    assert_eq!(home.phones.confirmation(id, &key(BLOB1)), Ok(Confirmation::Ended));
}

#[test]
fn a_second_phone_gets_no_request_from_a_used_code() {
    let home = Home::new();
    let pending = home.request(DAY);
    assert_eq!(home.redeem(pending.id, BLOB2, "Thief", DAY), Err(Failure::NoInvite));
    assert_eq!(
        home.phones.invite_state(pending.id),
        Ok(InviteState::Confirming(pending))
    );
}

#[test]
fn the_digits_are_six_and_random() {
    let drawn: std::collections::HashSet<String> = (0..20).map(|_| random_digits()).collect();
    assert!(drawn.len() > 1);
    assert!(
        drawn
            .iter()
            .all(|digits| digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_digit()))
    );
}
