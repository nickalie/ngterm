use super::*;
use crate::phones::authorized::tests::{BLOB1, BLOB2, key, pair};

/// The keys file and the book of one host.
pub(crate) struct Registry {
    root: tempfile::TempDir,
    pub(crate) phones: AuthorizedPhones,
    pub(crate) book: PushBook,
}

impl Registry {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        Self {
            phones: AuthorizedPhones::new(root.path().join("home/.ssh/authorized_keys")),
            book: PushBook::new(&root.path().join("state")),
            root,
        }
    }

    /// Pairs a phone that has the key `blob`, and files `registration` for it.
    pub(crate) fn enroll(&self, blob: &str, registration: &str) -> uuid::Uuid {
        let id = pair(&self.phones, blob, "Pocket");
        self.book.set(registration, &key(blob), &self.phones).unwrap();
        id
    }

    pub(crate) fn entries(&self) -> Vec<(String, String)> {
        self.book.entries().unwrap().into_iter().collect()
    }
}

fn entry(blob: &str, registration: &str) -> (String, String) {
    (blob.to_owned(), registration.to_owned())
}

#[test]
fn a_registration_is_filed_replaced_and_dropped_by_the_key_of_its_phone() {
    let host = Registry::new();
    assert_eq!(host.entries(), []);
    assert!(!host.book.file().exists());
    host.enroll(BLOB1, "reg_1");
    host.enroll(BLOB2, "reg-2");
    assert_eq!(host.entries(), [entry(BLOB1, "reg_1"), entry(BLOB2, "reg-2")]);
    host.book.set("reg_3", &key(BLOB1), &host.phones).unwrap();
    assert_eq!(host.entries(), [entry(BLOB1, "reg_3"), entry(BLOB2, "reg-2")]);
    host.book.clear(BLOB1, None).unwrap();
    assert_eq!(host.entries(), [entry(BLOB2, "reg-2")]);
}

#[test]
fn a_key_that_is_not_paired_and_a_text_that_is_no_registration_are_refused() {
    let host = Registry::new();
    host.enroll(BLOB1, "reg_1");
    let set = |text: &str, blob: &str| host.book.set(text, &key(blob), &host.phones).unwrap_err().to_string();
    assert_eq!(set("reg_2", BLOB2), "no paired phone has this key");
    for text in ["", "a b", "a\n", "é", "a=", &"x".repeat(REGISTRATION_LIMIT + 1)] {
        assert_eq!(
            set(text, BLOB1),
            "the registration is not a relay registration",
            "{text:?}"
        );
    }
    assert_eq!(host.entries(), [entry(BLOB1, "reg_1")]);
    let longest = "x".repeat(REGISTRATION_LIMIT);
    host.book.set(&longest, &key(BLOB1), &host.phones).unwrap();
}

#[test]
fn a_late_refusal_keeps_a_newer_registration() {
    let host = Registry::new();
    host.enroll(BLOB1, "reg_new");
    host.book.clear(BLOB1, Some("reg_old")).unwrap();
    assert_eq!(host.entries(), [entry(BLOB1, "reg_new")]);
    host.book.clear(BLOB1, Some("reg_new")).unwrap();
    assert_eq!(host.entries(), []);
}

#[test]
fn a_removed_phone_loses_its_registration() {
    let host = Registry::new();
    let removed = host.enroll(BLOB1, "reg_1");
    host.enroll(BLOB2, "reg_2");
    host.phones.remove(removed).unwrap();
    let kept = host.book.reconciled(&host.phones).unwrap();
    assert_eq!(kept, Entries::from([entry(BLOB2, "reg_2")]));
    assert_eq!(host.book.entries().unwrap(), kept);
}

#[test]
fn a_book_that_cannot_be_read_or_replaced_says_why() {
    let host = Registry::new();
    pair(&host.phones, BLOB1, "Pocket");
    std::fs::create_dir_all(host.book.file()).unwrap();
    let error = host
        .book
        .set("reg_1", &key(BLOB1), &host.phones)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with(&format!("cannot read {}: ", host.book.file().display())),
        "{error}"
    );
}

#[test]
fn a_malformed_book_counts_as_empty() {
    let host = Registry::new();
    host.enroll(BLOB1, "reg_1");
    std::fs::write(host.book.file(), "{").unwrap();
    assert_eq!(host.entries(), []);
}

/// Two programs that file at the same time both land.
#[test]
fn writers_wait_for_each_other() {
    let host = Registry::new();
    pair(&host.phones, BLOB1, "A");
    pair(&host.phones, BLOB2, "B");
    std::thread::scope(|scope| {
        for blob in [BLOB1, BLOB2] {
            let host = &host;
            scope.spawn(move || {
                for turn in 0..20 {
                    host.book.set(&format!("reg_{turn}"), &key(blob), &host.phones).unwrap();
                }
            });
        }
    });
    assert_eq!(host.entries(), [entry(BLOB1, "reg_19"), entry(BLOB2, "reg_19")]);
}

#[test]
fn the_book_is_private_and_leaves_no_other_file() {
    let host = Registry::new();
    host.enroll(BLOB1, "reg_1");
    // a file that another program opened to all is private again after the next write
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(host.book.file(), std::fs::Permissions::from_mode(0o644)).unwrap();
        host.book.set("reg_2", &key(BLOB1), &host.phones).unwrap();
        let mode = std::fs::metadata(host.book.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[cfg(windows)]
    assert_eq!(
        crate::owner_only::sddl_of(host.book.file()).unwrap(),
        crate::owner_only::owner_only_sddl_of_current_user(false).unwrap()
    );
    let mut names: Vec<_> = std::fs::read_dir(host.root.path().join("state"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["phone-push.json", "phone-push.json.lock"]);
}
