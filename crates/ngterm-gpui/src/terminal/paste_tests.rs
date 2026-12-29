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
    let offer = clipboard_offer(Some(&item), None, None);
    assert_eq!(offer.as_is_text(PathDialect::Posix).as_deref(), Some("/a\\ b"));
    assert_eq!(offer.route(false), PasteRoute::AsIs);

    let text = ClipboardItem::new_string("echo hi".to_owned());
    assert_eq!(
        clipboard_offer(Some(&text), None, None).action(),
        Some(PasteAction::Text("echo hi"))
    );

    let image = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec()));
    let offer = clipboard_offer(Some(&image), None, None);
    assert_eq!(offer.action(), Some(PasteAction::Image(PNG)));
    assert_eq!(offer.route(false), PasteRoute::StageHere);
    assert_eq!(offer.route(true), PasteRoute::SendToOrigin);

    assert_eq!(clipboard_offer(None, None, None).action(), None);
    assert_eq!(
        clipboard_offer(None, None, Some(PNG)).action(),
        Some(PasteAction::Image(PNG)),
        "an image read per MIME"
    );
    let words = ClipboardItem::new_string("words".to_owned());
    assert_eq!(
        clipboard_offer(Some(&words), None, Some(PNG)).action(),
        Some(PasteAction::Text("words"))
    );
}

#[test]
fn linuxs_uri_list_names_the_copied_files() {
    let text = ClipboardItem::new_string("my file.txt".to_owned());
    let offer = clipboard_offer(Some(&text), Some("file:///home/me/my%20file.txt\r\n"), None);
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
    let offer = clipboard_offer(Some(&item), None, None);
    let png = offer.image().unwrap();
    let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
    assert_eq!(decoded.to_rgb8(), pixels);

    let broken = ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Bmp, b"BM".to_vec()));
    assert_eq!(clipboard_offer(Some(&broken), None, None).action(), None);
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
            TerminalEvent::Paste { notice, .. } => Some(notice.clone()),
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
    shared.set_lead_covered(true);
    assert_eq!(
        finish(&shared, &pane, Ok("/covered".to_owned())),
        Some(COVERED.to_owned())
    );
    shared.set_lead_covered(false);
    // a held exit or a finished overlay holds the keys, as upstream's surface, which still takes the insert
    shared.hold_keys(Some(Rc::new(|| {})));
    assert_eq!(finish(&shared, &pane, Ok("/held/a.png".to_owned())), None);
    shared.hold_keys(None);
    assert_eq!(finish(&shared, &pane, Ok("/staged/a.png".to_owned())), None);
    wait_buffer(&mut f, "/staged/a.png");
    assert!(buffer(&f).contains("/held/a.png"));
    assert!(!buffer(&f).contains("/read-only") && !buffer(&f).contains("/covered"));
}

/// The fixture's terminal as the core reaches it.
fn surface(fixture: &Fixture) -> super::super::surface::TerminalSurface {
    fixture.terminal.read_with(fixture.cx, |terminal, _| terminal.surface())
}

fn outcome(fixture: &Fixture, ticket: u64) -> PasteOutcome {
    ngterm_host::Surface::paste_outcome(&mut surface(fixture), ticket)
}

/// `session.paste` ends once the copy answered (upstream's `pasteSession` awaiting the copy): running meanwhile, then
/// pasted, each end reported once.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_control_paste_runs_until_its_image_reached_the_origin(cx: &mut TestAppContext) {
    let origin_dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Origin::new(origin_dir.path().join("paste")));
    let spec = TerminalSpec {
        remote_host: Some("me@box".to_owned()),
        ..TerminalSpec::default()
    };
    let mut f = Fixture::with_spec(cx, spec, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            staging_root: origin_dir.path().join("unused"),
            runner: runner.clone(),
        });
        let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec());
        cx.write_to_clipboard(ClipboardItem::new_image(&image));
    });
    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    assert_eq!(outcome(&f, ticket), PasteOutcome::Running);
    f.settle(|f| notices(f).contains(&PasteNotice::Done));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Pasted);
    assert_eq!(
        outcome(&f, ticket),
        PasteOutcome::Refused(NOT_REALIZED.to_owned()),
        "an end is reported once"
    );
    wait_buffer(&mut f, ".png");
    assert_eq!(walk(&runner.root).len(), 1);
}

/// A pane of a Windows origin whose attach client reads no envelope as text.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_that_an_older_windows_origin_would_get_cut_shows_its_reason(cx: &mut TestAppContext) {
    use ngterm_core::attach_bridge::{Envelope, Message, VERSION};
    let announced: String = [Message::Hello, Message::ApcInput]
        .map(|message| {
            let envelope = Envelope {
                version: VERSION,
                nonce: "connection".into(),
                message,
            };
            String::from_utf8(envelope.encode()).unwrap()
        })
        .concat();
    let mut f = Fixture::with_pane(
        cx,
        TerminalSpec::default(),
        &format!("stty raw -echo; printf '%s' '{announced}'; printf 'ready\\r\\n'; exec cat -v"),
        "middle-click-action = clipboard-paste\n",
        |config| ngterm_term::PaneConfig {
            legacy_keys: true,
            attach_bridge: Some("connection".into()),
            ..config
        },
    );
    f.wait("ready");
    let reason = ngterm_term::PaneError::OlderOrigin.to_string();
    let long = "a".repeat(3000);
    f.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(long.clone())));
    assert!(f.perform("paste_from_clipboard"));
    f.settle(|f| !notices(f).is_empty());
    assert_eq!(notices(&f), [PasteNotice::Failed(reason.clone())]);
    let middle = gpui_kit::MouseButton::Middle;
    f.cx.simulate_mouse_down(Fixture::at(1, 0), middle, gpui_kit::Modifiers::default());
    f.cx.simulate_mouse_up(Fixture::at(1, 0), middle, gpui_kit::Modifiers::default());
    f.settle(|f| notices(f).len() > 1);
    assert_eq!(notices(&f)[1], PasteNotice::Failed(reason.clone()));

    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    f.settle(|f| outcome_peek(f, ticket));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(reason.clone()));
    assert_eq!(paste_text(&f.shared(), &long), Err(reason));
    assert!(!f.text().contains("aa"), "{}", f.text());
}

/// A held terminal keeps its pane after the program or the ssh of a remote pane ended.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_into_a_pane_whose_program_ended_shows_its_reason(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "printf 'ready\\r\\n'", "");
    f.settle(|f| f.pane().send(b"x") == Err(ngterm_term::PaneError::Closed));
    let reason = ngterm_term::PaneError::Closed.to_string();
    f.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("lost words".to_owned())));
    assert!(f.perform("paste_from_clipboard"));
    f.settle(|f| !notices(f).is_empty());
    assert_eq!(notices(&f), [PasteNotice::Failed(reason.clone())]);

    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    f.settle(|f| outcome_peek(f, ticket));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(reason.clone()));
    assert_eq!(
        ngterm_host::Surface::paste_text(&mut surface(&f), "lost words"),
        Err(reason)
    );
}

/// A refused `session.paste` replies with the reason and shows no panel; a user's refused paste shows it over the row.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_refused_control_paste_replies_and_a_users_shows_its_reason(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    f.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("never typed".to_owned())));
    f.shared().paste_copying.set(true);
    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    f.settle(|f| outcome_peek(f, ticket));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(STILL_COPYING.to_owned()));
    assert!(notices(&f).is_empty());

    f.shared().paste_copying.set(false);
    f.shared().set_lead_covered(true);
    assert!(f.perform("paste_from_clipboard"));
    f.settle(|f| !notices(f).is_empty());
    assert_eq!(notices(&f), [PasteNotice::Failed(COVERED.to_owned())]);
    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    f.settle(|f| outcome_peek(f, ticket));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(COVERED.to_owned()));

    f.shared().set_lead_covered(false);
    let ticket = ngterm_host::Surface::paste_clipboard(&mut surface(&f)).unwrap();
    f.settle(|f| outcome_peek(f, ticket));
    assert_eq!(outcome(&f, ticket), PasteOutcome::Pasted);
    wait_buffer(&mut f, "never typed");
}

/// Whether the paste of `ticket` ended, without taking its end.
fn outcome_peek(fixture: &Fixture, ticket: u64) -> bool {
    fixture.shared().paste_tickets.borrow().ended.contains_key(&ticket)
}

/// A torn-down terminal never runs its queued paste, so its ticket ends as never realized.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_torn_down_terminals_paste_ends_not_realized(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, ECHO, "");
    let ticket = open_ticket(&f.shared());
    f.shared().teardown();
    assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(NOT_REALIZED.to_owned()));
    assert_eq!(ngterm_host::Surface::paste_clipboard(&mut surface(&f)), None);
}

/// A program's per-MIME write of an image alone (the Kitty clipboard protocol), which GPUI's item does not carry,
/// pastes as a staged PNG on Linux.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn an_image_written_per_mime_pastes_as_a_staged_png(cx: &mut TestAppContext) {
    use super::super::selection_clipboard::fake::Fake;
    let staging = tempfile::tempdir().unwrap();
    let root = staging.path().join("paste");
    let mut f = Fixture::new(cx, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            staging_root: root.clone(),
            runner: Arc::new(ProcessRemoteRunner),
        });
    });
    Fake::System.write(vec![ngterm_term::ClipboardContent {
        mime: PNG_MIME.to_owned(),
        data: PNG.to_vec(),
    }]);
    assert!(f.perform("paste_from_clipboard"));
    wait_buffer(&mut f, ".png");
    let staged = walk(&root);
    assert_eq!(staged.len(), 1, "{staged:?}");
    assert_eq!(std::fs::read(&staged[0]).unwrap(), PNG);
    Fake::System.write(Vec::new());
}

/// A drop of local files on a local pane inserts their escaped paths at once; a drop while a copy runs is refused over
/// the row.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_local_drop_inserts_its_paths_and_one_during_a_copy_is_refused(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    let paths = ExternalPaths(vec![PathBuf::from("/tmp/my notes.txt")].into());
    f.view.update(f.cx, |view, cx| view.dropped(&paths, cx));
    wait_buffer(&mut f, "/tmp/my\\ notes.txt");
    assert!(notices(&f).is_empty());

    f.shared().paste_copying.set(true);
    f.view.update(f.cx, |view, cx| view.dropped(&paths, cx));
    f.settle(|f| !notices(f).is_empty());
    assert_eq!(notices(&f), [PasteNotice::Failed(STILL_COPYING.to_owned())]);
}

/// A paste reaching a terminal whose pane is gone inserts nothing and ends as never realized.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_paste_into_a_torn_down_terminal_ends_not_realized(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, ECHO, "");
    let shared = f.shared();
    shared.teardown();
    let text = PasteOffer::new(vec![], Some("words".to_owned()), None);
    let image = PasteOffer::new(vec![], None, Some(PNG.to_vec()));
    let tickets = f.terminal.update(f.cx, |_, cx| {
        [&text, &image].map(|offer| {
            let ticket = open_ticket(&shared);
            paste(&shared, offer, false, Some(ticket), cx);
            ticket
        })
    });
    for ticket in tickets {
        assert_eq!(outcome(&f, ticket), PasteOutcome::Refused(NOT_REALIZED.to_owned()));
    }
    assert!(!shared.paste_copying.get());
}

/// A ticket another terminal issued (its pane got a new terminal while the wait ran) ends as never realized here, and
/// this terminal's own ticket keeps running.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_ticket_of_another_terminal_ends_not_realized(cx: &mut TestAppContext) {
    let f = Fixture::new(cx, ECHO, "");
    let ours = open_ticket(&f.shared());
    let theirs = LAST_TICKET.load(Ordering::Relaxed) + 1;
    assert_eq!(outcome(&f, theirs), PasteOutcome::Refused(NOT_REALIZED.to_owned()));
    assert_eq!(outcome(&f, ours), PasteOutcome::Running);
}

/// A copy whose terminal went away before it ended still ends through the paste sink, so the row's panel closes.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_copy_whose_terminal_went_away_ends_through_the_sink(cx: &mut TestAppContext) {
    let origin_dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Origin::new(origin_dir.path().join("paste")));
    let source = tempfile::tempdir().unwrap();
    let file = source.path().join("notes.txt");
    std::fs::write(&file, "local notes").unwrap();
    let spec = TerminalSpec {
        remote_host: Some("me@box".to_owned()),
        ..TerminalSpec::default()
    };
    let f = Fixture::with_spec(cx, spec, ECHO, "");
    f.cx.update(|_, cx| {
        cx.set_global(PasteTransfer {
            staging_root: source.path().join("unused"),
            runner: runner.clone(),
        });
    });
    let ended = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = Rc::clone(&ended);
    f.shared()
        .set_paste_sink(Rc::new(move |copy, notice| seen.borrow_mut().push((copy, notice))));
    let Fixture {
        terminal,
        view,
        cx,
        events,
        ..
    } = f;
    let weak = terminal.downgrade();
    let paths = ExternalPaths(vec![file].into());
    // no run until parked between the drop and the teardown: the copy is still running when the terminal goes
    cx.update(|_, cx| view.update(cx, |view, cx| view.dropped(&paths, cx)));
    let copying = events
        .borrow()
        .iter()
        .find_map(|event| match event {
            TerminalEvent::Paste {
                copy,
                notice: PasteNotice::Copying { .. },
            } => Some(*copy),
            _ => None,
        })
        .expect("the drop started a copy");
    cx.update(move |window, _| {
        window.remove_window();
        drop((terminal, view));
    });
    cx.run_until_parked();
    assert!(weak.upgrade().is_none());
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while ended.borrow().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the copy never ended");
        cx.run_until_parked();
        std::thread::yield_now();
    }
    assert!(
        matches!(ended.borrow().as_slice(), [(copy, PasteNotice::Done)] if *copy == copying),
        "{:?}",
        ended.borrow()
    );
    assert_eq!(walk(&runner.root).len(), 1, "the copy reached the origin");
}

/// Upstream's `testPastedTextIsFramedOnlyWhenTheProgramAskedAndCannotCloseTheFrame`: `session.paste.text` frames the
/// text only when the program set bracketed paste, and an embedded terminator loses its ESC.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_text_paste_is_framed_only_when_the_program_asked_and_cannot_close_the_frame(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for (bracketed, expected) in [(true, "\x1b[200~a [201~b\nc\x1b[201~"), (false, "a [201~b\rc")] {
        let capture = dir.path().join(format!("raw-{bracketed}"));
        let mode = if bracketed { "printf '\\033[?2004h'; " } else { "" };
        let script = format!(
            "{mode}stty raw -echo; printf 'ready\\r\\n'; exec cat > '{}'",
            capture.display()
        );
        let mut f = Fixture::new(&mut *cx, &script, "");
        let pasted = ngterm_host::Surface::paste_text(&mut surface(&f), "a\x1b[201~b\nc");
        assert_eq!(pasted, Ok(()));
        f.settle(|_| std::fs::read_to_string(&capture).is_ok_and(|raw| raw == expected));
    }
}

/// `session.paste.text` refuses while a copy runs or another machine leads the pane, and once the terminal is gone.
#[gpui_kit::test]
#[cfg_attr(windows, ignore = "drives its pane with a POSIX sh script")]
fn a_text_paste_refuses_a_pane_that_takes_no_paste(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, ECHO, "");
    let paste = |f: &Fixture| ngterm_host::Surface::paste_text(&mut surface(f), "never pasted");
    f.shared().paste_copying.set(true);
    assert_eq!(paste(&f), Err(STILL_COPYING.to_owned()));
    f.shared().paste_copying.set(false);
    f.shared().set_lead_covered(true);
    assert_eq!(paste(&f), Err(COVERED.to_owned()));
    f.shared().set_lead_covered(false);
    f.shared().set_readonly(true);
    assert_eq!(paste(&f), Ok(()), "a read-only terminal drops it as libghostty does");
    f.shared().set_readonly(false);
    assert_eq!(
        ngterm_host::Surface::paste_text(&mut surface(&f), "pasted words"),
        Ok(())
    );
    wait_buffer(&mut f, "pasted words");
    assert!(!buffer(&f).contains("never pasted"));
    f.shared().teardown();
    assert_eq!(paste(&f), Err(NOT_REALIZED.to_owned()));
}
