//! One accepting page's drops and pastes against a page that records its answers, a fake ssh and a core.

use std::cell::Cell;
use std::fs::File;
use std::sync::Mutex;
use std::time::Duration;

use gpui_kit::TestAppContext;
use ngterm_core::NotificationEffect;
use ngterm_core::html::{HtmlPageFlags, ReplicaContent};
use ngterm_core::paste_transfer::PasteUrl;
use ngterm_core::remote::tree::RemoteCommandResult;

use super::super::test_model::Model;
use super::*;
use crate::terminal::paste::PasteTransfer;

const DROP: Gesture = Gesture::Drop { x: 3.0, y: 4.5 };

type Answers = RefCell<Vec<(u32, Result<Value, String>)>>;

struct Page {
    overlay: HtmlOverlay,
    host: Option<String>,
    poster: Poster,
    files: Files<u32>,
    answers: Answers,
}

impl FilePage for Page {
    type Wait = u32;
    fn files(&self) -> &Files<u32> {
        &self.files
    }
    fn overlay(&self) -> HtmlOverlay {
        self.overlay.clone()
    }
    fn origin_host(&self) -> Option<String> {
        self.host.clone()
    }
    fn poster(&self) -> &Poster {
        &self.poster
    }
    fn answer_wait(&self, wait: u32, answer: Result<Value, String>) {
        self.answers.borrow_mut().push((wait, answer));
    }
    fn take_requests(&self) -> Vec<u32> {
        Vec::new()
    }
}

/// An ssh that answers `reply` to each transfer.
struct Ssh {
    reply: &'static str,
    hosts: Mutex<Vec<String>>,
}

impl InputRunner for Ssh {
    fn run(&self, argv: &[String], _: Duration, _: File) -> RemoteCommandResult {
        self.hosts.lock().unwrap().push(argv.join(" "));
        RemoteCommandResult {
            status: 0,
            stdout: self.reply.to_owned(),
            stderr: String::new(),
        }
    }
}

struct Fixture {
    page: Rc<Page>,
    model: Model,
    ssh: Arc<Ssh>,
    folder: tempfile::TempDir,
    token: Cell<u32>,
}

fn accepting() -> HtmlPageFlags {
    HtmlPageFlags {
        javascript: true,
        accept_files: true,
        ..HtmlPageFlags::default()
    }
}

fn file_page() -> HtmlOverlay {
    let source = HtmlSource::File {
        path: "/srv/page.html".to_owned(),
        grant_root: None,
    };
    HtmlOverlay::new(source, accepting())
}

fn replica() -> HtmlOverlay {
    let source = HtmlSource::Replica {
        path: "/srv/page.html".to_owned(),
        content: ReplicaContent::Html,
    };
    HtmlOverlay::new(source, accepting())
}

impl Fixture {
    fn new(overlay: HtmlOverlay, host: Option<&str>, reply: &'static str, cx: &mut TestAppContext) -> Self {
        let model = Model::new(&overlay);
        let folder = tempfile::tempdir().unwrap();
        let ssh = Arc::new(Ssh {
            reply,
            hosts: Mutex::default(),
        });
        let transfer = PasteTransfer {
            staging_root: folder.path().join("paste"),
            runner: ssh.clone(),
        };
        cx.update(|cx| cx.set_global(transfer));
        let page = Rc::new(Page {
            files: Files::new(&overlay),
            overlay,
            host: host.map(str::to_owned),
            poster: model.poster(),
            answers: RefCell::default(),
        });
        Self {
            page,
            model,
            ssh,
            folder,
            token: Cell::new(0),
        }
    }

    /// The page asks for its next files; the request's number.
    fn wait(&self) -> u32 {
        let token = self.token.get() + 1;
        self.token.set(token);
        reject(&*self.page, self.page.files.arm(token));
        token
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.folder.path().join(name);
        std::fs::write(&path, name).unwrap();
        path
    }

    fn start(&self, offer: PasteOffer, gesture: Gesture, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| take(&self.page, offer, gesture, cx))
    }

    fn take(&self, offer: PasteOffer, gesture: Gesture, cx: &mut TestAppContext) -> bool {
        let taken = self.start(offer, gesture, cx);
        cx.run_until_parked();
        taken
    }

    fn answers(&self) -> Vec<(u32, Result<Value, String>)> {
        self.page.answers.take()
    }

    /// The reasons the user was told since the last call.
    fn failures(&mut self) -> Vec<String> {
        self.model.drain();
        self.model
            .state
            .take_frontend_work()
            .banners
            .into_iter()
            .filter_map(|effect| match effect {
                NotificationEffect::App { body, .. } => Some(body),
                _ => None,
            })
            .collect()
    }
}

fn files(paths: &[PathBuf]) -> PasteOffer {
    PasteOffer::new(paths.iter().cloned().map(PasteUrl::File).collect(), None, None)
}

fn image() -> PasteOffer {
    PasteOffer::new(Vec::new(), None, Some(vec![1, 2, 3]))
}

fn text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

#[gpui_kit::test]
fn a_local_page_hears_the_unescaped_paths_of_a_drop_and_of_a_paste(cx: &mut TestAppContext) {
    let mut f = Fixture::new(file_page(), None, "", cx);
    let (one, two) = (f.file("my report.txt"), f.file("b.txt"));
    let first = f.wait();
    let offer = PasteOffer::new(
        vec![
            PasteUrl::File(one.clone()),
            PasteUrl::Web("https://example.com".to_owned()),
            PasteUrl::File(two.clone()),
        ],
        None,
        None,
    );
    assert!(f.take(offer, DROP, cx));
    let paths = json!([text(&one), text(&two)]);
    assert_eq!(
        f.answers(),
        [(first, Ok(json!({"paths": paths, "kind": "drop", "x": 3.0, "y": 4.5})))]
    );
    let second = f.wait();
    assert!(f.take(files(std::slice::from_ref(&two)), Gesture::Paste, cx));
    assert_eq!(
        f.answers(),
        [(second, Ok(json!({"paths": [text(&two)], "kind": "paste"})))]
    );
    assert!(f.ssh.hosts.lock().unwrap().is_empty());
    assert!(f.failures().is_empty());
}

#[gpui_kit::test]
fn an_image_for_a_local_page_is_staged_here(cx: &mut TestAppContext) {
    let f = Fixture::new(file_page(), None, "", cx);
    f.wait();
    assert!(f.take(image(), Gesture::Paste, cx));
    let answer = f.answers().remove(0).1.unwrap();
    let staged = PathBuf::from(answer["paths"][0].as_str().unwrap());
    assert!(staged.starts_with(f.folder.path()), "{staged:?}");
    assert_eq!(std::fs::read(&staged).unwrap(), [1, 2, 3]);
}

#[gpui_kit::test]
fn a_page_of_another_machine_hears_the_paths_there(cx: &mut TestAppContext) {
    let mut f = Fixture::new(replica(), Some("me@box"), "{\"paths\":[\"/far/a b.txt\"]}\n", cx);
    let file = f.file("a b.txt");
    let wait = f.wait();
    assert!(f.take(files(&[file]), Gesture::Paste, cx));
    assert_eq!(
        f.answers(),
        [(wait, Ok(json!({"paths": ["/far/a b.txt"], "kind": "paste"})))]
    );
    let hosts = f.ssh.hosts.lock().unwrap().clone();
    assert!(hosts.len() == 1 && hosts[0].contains("me@box"), "{hosts:?}");
    assert!(f.failures().is_empty());
}

#[gpui_kit::test]
fn a_page_of_another_machine_never_hears_a_path_of_this_one(cx: &mut TestAppContext) {
    for (host, reply, reason) in [
        (
            Some("me@box"),
            "{\"paths\":[\"/a\",\"/b\"]}\n",
            "the origin answered for a different paste",
        ),
        (Some("me@box"), "{\"error\":\"too large\"}\n", "too large"),
        (None, "", NO_ORIGIN),
    ] {
        let mut f = Fixture::new(replica(), host, reply, cx);
        let file = f.file("a.txt");
        f.wait();
        assert!(f.take(files(&[file]), DROP, cx));
        assert!(f.answers().is_empty(), "{reason}");
        let failures = f.failures();
        assert!(failures.len() == 1 && failures[0].contains(reason), "{failures:?}");
        // the wait stands: the next drop is the page's
        assert!(f.page.files.begin().is_some());
    }
}

#[gpui_kit::test]
fn a_page_that_does_not_wait_gets_nothing_and_the_user_hears_why(cx: &mut TestAppContext) {
    let mut f = Fixture::new(file_page(), None, "", cx);
    let file = f.file("a.txt");
    assert!(f.take(files(std::slice::from_ref(&file)), DROP, cx));
    assert!(f.failures()[0].contains(NOT_READY));
    let wait = f.wait();
    assert!(f.start(files(std::slice::from_ref(&file)), DROP, cx));
    assert!(f.start(files(&[file]), DROP, cx));
    cx.run_until_parked();
    assert!(f.failures()[0].contains(NOT_READY), "one copy at a time");
    let answers = f.answers();
    assert!(answers.len() == 1 && answers[0].0 == wait, "{answers:?}");
}

#[gpui_kit::test]
fn a_new_document_or_wait_or_a_close_drops_the_copy_in_flight(cx: &mut TestAppContext) {
    let mut f = Fixture::new(file_page(), None, "", cx);
    let file = f.file("a.txt");
    let changed = Err(DOCUMENT_CHANGED.to_owned());
    let first = f.wait();
    f.start(files(std::slice::from_ref(&file)), DROP, cx);
    reject(&*f.page, f.page.files.document_changed());
    cx.run_until_parked();
    assert_eq!(f.answers(), [(first, changed.clone())]);

    let second = f.wait();
    f.start(files(std::slice::from_ref(&file)), DROP, cx);
    let third = f.wait();
    cx.run_until_parked();
    assert_eq!(f.answers(), [(second, changed)]);

    f.start(files(&[file]), DROP, cx);
    reject(&*f.page, f.page.files.close());
    cx.run_until_parked();
    let late = f.wait();
    let closed = Err(CLOSED.to_owned());
    assert_eq!(f.answers(), [(third, closed.clone()), (late, closed)]);
    assert!(f.failures().is_empty());
}

#[gpui_kit::test]
fn only_a_scripted_file_page_opened_for_files_takes_them(cx: &mut TestAppContext) {
    let mut plain = file_page();
    plain.flags.accept_files = false;
    let mut scriptless = file_page();
    scriptless.flags.javascript = false;
    let url = HtmlSource::Url(url::Url::parse("https://example.invalid").unwrap());
    for overlay in [plain, scriptless, HtmlOverlay::new(url, accepting())] {
        let mut f = Fixture::new(overlay, None, "", cx);
        let file = f.file("a.txt");
        let wait = f.wait();
        assert_eq!(f.answers(), [(wait, Err(CLOSED.to_owned()))]);
        assert!(!f.take(files(&[file]), DROP, cx));
        assert!(f.failures().is_empty());
    }
    let f = Fixture::new(file_page(), None, "", cx);
    f.wait();
    let words = PasteOffer::new(Vec::new(), Some("ls".to_owned()), Some(vec![1]));
    assert!(!f.take(words, Gesture::Paste, cx), "text stays the page's own paste");
}

#[test]
fn a_drop_point_is_in_the_pages_own_pixels() {
    assert_eq!(Gesture::drop_at(30.0, 15.0, 1.5), Gesture::Drop { x: 20.0, y: 10.0 });
}
