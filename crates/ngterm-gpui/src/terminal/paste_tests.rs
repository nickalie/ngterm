//! The clipboard's and a drop's offer, and pastes over a real PTY: an image staged on this machine, files copied to a
//! remote pane's origin through a fake ssh, and the refusals.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use gpui_kit::TestAppContext;
use ngterm_core::paste_transfer::Reply;
use ngterm_core::paste_transfer::bundle::Limits;
use ngterm_core::remote::tree::RemoteCommandResult;

use super::super::surface::tests::{ECHO, Fixture};
use super::super::{TerminalEvent, TerminalSpec};
use super::*;

const PNG: &[u8] = crate::app_icon::PNG;

fn bmp() -> (image::RgbImage, Vec<u8>) {
    let pixels = image::RgbImage::from_raw(2, 1, vec![200, 40, 40, 10, 220, 30]).unwrap();
    let mut bmp = Vec::new();
    pixels
        .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
        .unwrap();
    (pixels, bmp)
}

#[test]
fn files_win_over_text_and_text_over_an_image() {
    let mut item = ClipboardItem::new_string("/a b".to_owned());
    item.entries.push(ClipboardEntry::ExternalPaths(ExternalPaths(
        vec![PathBuf::from("/a b")].into(),
    )));
    let offer = clipboard_offer(Some(&item), None);
    assert_eq!(offer.as_is_text(PathDialect::Posix).as_deref(), Some("/a\\ b"));
    assert_eq!(offer.route(false), PasteRoute::AsIs);

    let text = ClipboardItem::new_string("echo hi".to_owned());
    assert_eq!(
        clipboard_offer(Some(&text), None).action(),
        Some(PasteAction::Text("echo hi"))
    );

    let image = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec()));
    let offer = clipboard_offer(Some(&image), None);
    assert_eq!(offer.action(), Some(PasteAction::Image(PNG)));
    assert_eq!(offer.route(false), PasteRoute::StageHere);
    assert_eq!(offer.route(true), PasteRoute::SendToOrigin);

    assert_eq!(clipboard_offer(None, None).action(), None);
}

#[test]
fn linuxs_uri_list_names_the_copied_files() {
    let text = ClipboardItem::new_string("my file.txt".to_owned());
    let offer = clipboard_offer(Some(&text), Some("file:///home/me/my%20file.txt\r\n"));
    let expected = if cfg!(windows) {
        "\"file:///home/me/my%20file.txt\""
    } else {
        "/home/me/my\\ file.txt"
    };
    assert_eq!(offer.as_is_text(PathDialect::local()).as_deref(), Some(expected));
}

#[test]
fn a_clipboard_bitmap_becomes_a_png_and_an_undecodable_image_is_dropped() {
    let (pixels, bmp) = bmp();
    let item = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Bmp, bmp));
    let offer = clipboard_offer(Some(&item), None);
    let png = offer.image().unwrap();
    let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
    assert_eq!(decoded.to_rgb8(), pixels);

    let broken = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Bmp, b"BM".to_vec()));
    assert_eq!(clipboard_offer(Some(&broken), None).action(), None);
}

#[test]
fn a_drop_offers_its_paths() {
    let paths = ExternalPaths(vec![PathBuf::from("/x/a.png"), PathBuf::from("/y")].into());
    let offer = drop_offer(&paths);
    assert_eq!(offer.files(), vec![Path::new("/x/a.png"), Path::new("/y")]);
}

/// An origin whose `paste receive` stages into its own folder, and what it ran.
pub(crate) struct Origin {
    root: PathBuf,
    ran: Mutex<Vec<String>>,
}

impl Origin {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            ran: Mutex::default(),
        }
    }

    /// The remote commands run so far.
    pub(crate) fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap().clone()
    }
}

impl InputRunner for Origin {
    fn run(&self, argv: &[String], _: Duration, mut input: File) -> RemoteCommandResult {
        self.ran.lock().unwrap().push(argv.last().cloned().unwrap_or_default());
        let mut raw = Vec::new();
        input.read_to_end(&mut raw).unwrap();
        let reply = match PasteStaging::new(self.root.clone()).receive(raw.as_slice(), Limits::STANDARD) {
            Ok(paths) => Reply::paths(paths),
            Err(error) => Reply::error(error.to_string()),
        };
        RemoteCommandResult {
            status: i32::from(reply.paths.is_none()),
            stdout: reply.line(),
            stderr: String::new(),
        }
    }
}

fn notices(fixture: &Fixture) -> Vec<PasteNotice> {
    fixture
        .events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            TerminalEvent::Paste(notice) => Some(notice.clone()),
            _ => None,
        })
        .collect()
}

/// The pane's whole buffer with soft wraps joined, so a long pasted path reads as one.
fn buffer(fixture: &Fixture) -> String {
    fixture
        .pane()
        .read_text(ngterm_term::TextRegion::All)
        .unwrap_or_default()
}

fn wait_buffer(fixture: &mut Fixture, needle: &str) {
    fixture.settle(|fixture| buffer(fixture).contains(needle));
}

fn paste_clipboard(fixture: &mut Fixture, item: ClipboardItem) {
    fixture.cx.update(|_, cx| cx.write_to_clipboard(item));
    assert!(fixture.perform("paste_from_clipboard"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn an_image_only_clipboard_pastes_the_path_of_a_png_staged_here(cx: &mut TestAppContext) {
    let staging = tempfile::tempdir().unwrap();
    let root = staging.path().join("paste");
    let runner = Arc::new(Origin::new(staging.path().join("unused")));
    let mut f = Fixture::new(cx, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            staging_root: root.clone(),
            runner: runner.clone(),
        });
    });
    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec());
    paste_clipboard(&mut f, ClipboardItem::new_image(&image));
    wait_buffer(&mut f, ".png");

    let staged: Vec<PathBuf> = walk(&root);
    assert_eq!(staged.len(), 1, "{staged:?}");
    assert_eq!(std::fs::read(&staged[0]).unwrap(), PNG);
    let name = staged[0].file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("clipboard-") && buffer(&f).contains(name),
        "{}",
        buffer(&f)
    );
    assert_eq!(notices(&f), [PasteNotice::Done]);
    assert!(runner.ran().is_empty(), "a local pane's image never goes over ssh");
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn files_dropped_on_a_remote_pane_are_copied_to_its_origin_and_their_paths_pasted(cx: &mut TestAppContext) {
    let origin_dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Origin::new(origin_dir.path().join("paste")));
    let source = tempfile::tempdir().unwrap();
    let file = source.path().join("notes.txt");
    std::fs::write(&file, "local notes").unwrap();
    let spec = TerminalSpec {
        remote_host: Some("me@box".to_owned()),
        ..TerminalSpec::default()
    };
    let mut f = Fixture::with_spec(cx, spec, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            staging_root: source.path().join("unused"),
            runner: runner.clone(),
        });
    });
    let paths = ExternalPaths(vec![file].into());
    f.view.update(f.cx, |view, cx| view.dropped(&paths, cx));
    wait_buffer(&mut f, "notes.txt");

    let staged = walk(&runner.root);
    assert_eq!(staged.len(), 1);
    assert_eq!(std::fs::read_to_string(&staged[0]).unwrap(), "local notes");
    assert!(buffer(&f).contains(staged[0].to_str().unwrap()), "{}", buffer(&f));
    assert!(runner.ran()[0].contains("paste receive"));
    assert_eq!(
        notices(&f),
        [
            PasteNotice::Copying {
                host: "me@box".to_owned()
            },
            PasteNotice::Done
        ]
    );
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_while_one_copies_is_refused_and_a_failed_copy_inserts_nothing(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(cx, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            // a file where the folder goes: the staging fails
            staging_root: {
                let blocker = root.path().join("blocker");
                std::fs::write(&blocker, "").unwrap();
                blocker.join("paste")
            },
            runner: Arc::new(ProcessRemoteRunner),
        });
    });
    f.shared().paste_copying.set(true);
    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec());
    paste_clipboard(&mut f, ClipboardItem::new_image(&image));
    f.settle(|f| !notices(f).is_empty());
    assert_eq!(notices(&f), [PasteNotice::Failed(STILL_COPYING.to_owned())]);

    f.shared().paste_copying.set(false);
    f.events.borrow_mut().clear();
    paste_clipboard(&mut f, ClipboardItem::new_image(&image));
    f.settle(|f| !notices(f).is_empty());
    assert!(
        matches!(notices(&f).as_slice(), [PasteNotice::Failed(reason)] if reason.starts_with("cannot create")),
        "{:?}",
        notices(&f)
    );
    assert!(!f.shared().paste_copying.get());
    assert!(!buffer(&f).contains(".png"));
}

#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_text_paste_and_a_read_only_terminal_keep_their_ways(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    paste_clipboard(&mut f, ClipboardItem::new_string("plain words".to_owned()));
    wait_buffer(&mut f, "plain words");
    f.shared().set_readonly(true);
    let paths = ExternalPaths(vec![PathBuf::from("/never/pasted")].into());
    f.view.update(f.cx, |view, cx| view.dropped(&paths, cx));
    f.cx.run_until_parked();
    assert!(!buffer(&f).contains("/never/pasted"));
    assert!(notices(&f).is_empty());
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn the_apps_transfer_stages_in_the_default_folder() {
    assert_eq!(PasteTransfer::default().staging_root, default_root(&ProcessEnv));
}

/// A copy's answer goes only into the pane it was made for, never a read-only or covered one.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_copys_answer_reaches_only_the_pane_it_was_made_for(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    let shared = f.shared();
    let pane = Rc::downgrade(&f.pane());
    assert_eq!(
        finish(&shared, &pane, Err("refused".to_owned())),
        Some("refused".to_owned())
    );
    assert_eq!(
        finish(&shared, &std::rc::Weak::new(), Ok("/gone".to_owned())),
        Some(NOT_REALIZED.to_owned())
    );
    shared.set_readonly(true);
    assert_eq!(finish(&shared, &pane, Ok("/read-only".to_owned())), None);
    shared.set_readonly(false);
    shared.hold_keys(Some(Rc::new(|| {})));
    assert_eq!(
        finish(&shared, &pane, Ok("/covered".to_owned())),
        Some(COVERED.to_owned())
    );
    shared.hold_keys(None);
    assert_eq!(finish(&shared, &pane, Ok("/staged/a.png".to_owned())), None);
    wait_buffer(&mut f, "/staged/a.png");
    assert!(!buffer(&f).contains("/read-only") && !buffer(&f).contains("/covered"));
}
