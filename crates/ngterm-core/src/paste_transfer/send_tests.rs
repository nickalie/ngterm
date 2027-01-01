//! The copy to an origin over a fake ssh that stages what it reads, and upstream's reply cases
//! (`PasteStagingTests.aReceiveRunReadsAsPathsOrTheReasonThereAreNone`).

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Mutex;

use super::super::PasteUrl;
use super::super::bundle::tests::Fixture;
use super::super::staging::PasteStaging;
use super::*;

/// An origin whose `paste receive` stages into `root`, recording what ran.
struct Origin {
    root: PathBuf,
    ran: Mutex<Vec<(Vec<String>, Duration)>>,
    answer: Option<RemoteCommandResult>,
}

impl Origin {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            ran: Mutex::new(Vec::new()),
            answer: None,
        }
    }
}

impl InputRunner for Origin {
    fn run(&self, argv: &[String], deadline: Duration, mut input: File) -> RemoteCommandResult {
        self.ran.lock().unwrap().push((argv.to_vec(), deadline));
        if let Some(answer) = &self.answer {
            return answer.clone();
        }
        let mut raw = Vec::new();
        input.read_to_end(&mut raw).unwrap();
        let reply = match PasteStaging::new(self.root.clone()).receive(raw.as_slice(), Limits::STANDARD) {
            Ok(paths) => Reply::paths(paths),
            Err(error) => Reply::error(error.to_string()),
        };
        RemoteCommandResult {
            status: i32::from(reply.paths.is_none()),
            stdout: format!("{}\n", reply.line()),
            stderr: String::new(),
        }
    }
}

fn result(status: i32, stdout: &str, stderr: &str) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

#[cfg(unix)]
#[test]
fn pasted_files_are_staged_on_the_origin_and_their_paths_inserted_in_offer_order() {
    let fixture = Fixture::new();
    let file = fixture.file("my report.txt", "hello");
    let folder = fixture.folder("pics", &[("x.png", "png")]);
    let origin = Origin::new(fixture.root().join("origin/paste"));
    let offer = PasteOffer::new(
        vec![
            PasteUrl::File(file),
            PasteUrl::Web("https://example.com".to_owned()),
            PasteUrl::File(folder),
        ],
        None,
        None,
    );

    let text = send(&origin, "me@box", &offer, "unused.png").unwrap();

    let words: Vec<&str> = text.split(' ').collect();
    assert_eq!(words.len(), 4, "{text}");
    assert!(words[0].starts_with(origin.root.to_str().unwrap()) && words[0].ends_with("my\\"));
    assert_eq!(words[1], "report.txt");
    assert_eq!(words[2], "https://example.com");
    let staged = std::path::Path::new(words[3]);
    assert_eq!(std::fs::read_to_string(staged.join("x.png")).unwrap(), "png");
    let ran = origin.ran.lock().unwrap();
    assert_eq!(ran.len(), 1);
    assert!(ran[0].0.last().unwrap().contains("paste receive"));
    assert!(ran[0].1 >= BASE_DEADLINE);
}

#[cfg(unix)]
#[test]
fn a_pasted_image_is_staged_on_the_origin_under_its_name() {
    let fixture = Fixture::new();
    let origin = Origin::new(fixture.root().join("paste"));
    let offer = PasteOffer::new(vec![], None, Some(vec![1, 2, 3]));
    let text = send(&origin, "me@box", &offer, "clipboard-20260101-000000.png").unwrap();
    assert!(text.ends_with("/clipboard-20260101-000000.png"), "{text}");
    assert_eq!(std::fs::read(&text).unwrap(), [1, 2, 3]);
}

#[test]
fn a_failed_or_mismatched_reply_inserts_nothing() {
    let fixture = Fixture::new();
    let offer = PasteOffer::new(vec![], None, Some(vec![1]));
    let mut origin = Origin::new(fixture.root().join("paste"));
    origin.answer = Some(result(0, "{\"paths\":[\"/a\",\"/b\"]}\n", ""));
    assert_eq!(send(&origin, "me@box", &offer, "a.png"), Err(MISMATCH.to_owned()));
    origin.answer = Some(result(1, "{\"error\":\"too large\"}\n", ""));
    assert_eq!(send(&origin, "me@box", &offer, "a.png"), Err("too large".to_owned()));
    let missing = PasteOffer::new(vec![PasteUrl::File(fixture.root().join("gone"))], None, None);
    assert_eq!(
        send(&origin, "me@box", &missing, "a.png"),
        Err("gone is not a regular file or folder".to_owned())
    );
    assert_eq!(
        send(&origin, "-oProxyCommand=x", &offer, "a.png"),
        Err("the origin cannot be reached for this paste".to_owned())
    );
}

#[test]
fn an_agterm_origin_too_old_for_a_paste_is_named_as_agterm() {
    let fixture = Fixture::new();
    let offer = PasteOffer::new(vec![], None, Some(vec![1]));
    let mut origin = Origin::new(fixture.root().join("paste"));
    origin.answer = Some(result(64, "", "Error: Unexpected argument 'receive'"));
    assert_eq!(
        send(&origin, "agterm:me@box", &offer, "a.png"),
        Err("the origin's agterm is too old to receive pasted files".to_owned())
    );
}

#[test]
fn a_receive_run_reads_as_paths_or_the_reason_there_are_none() {
    for (run, expected) in [
        (
            result(0, "{\"paths\":[\"/c/a.png\"]}\n", ""),
            Reply::paths(vec!["/c/a.png".to_owned()]),
        ),
        (result(1, "{\"error\":\"too large\"}\n", ""), Reply::error("too large")),
        (
            result(64, "", "error: unrecognized subcommand 'paste'"),
            Reply::error("the origin's ngterm is too old to receive pasted files"),
        ),
        (
            result(1, "", "ngtermctl: paste receive is not supported by this build"),
            Reply::error("the origin's ngterm is too old to receive pasted files"),
        ),
        (
            result(-1, "", "the remote did not answer in time"),
            Reply::error("the remote did not answer in time"),
        ),
        (
            result(255, "", ""),
            Reply::error("the paste could not be copied (exit 255)"),
        ),
        (
            result(1, "{\"paths\":[\"/c/a.png\"]}\n", ""),
            Reply::error("the paste could not be copied"),
        ),
    ] {
        assert_eq!(reply_of(&run, RemotePeer::Ngterm), expected, "{run:?}");
    }
}

#[test]
fn the_reply_line_is_upstreams_sorted_form() {
    assert_eq!(Reply::paths(vec!["/a/b".to_owned()]).line(), "{\"paths\":[\"/a/b\"]}");
    assert_eq!(Reply::error("x").line(), "{\"error\":\"x\"}");
}

#[cfg(unix)]
#[test]
fn the_process_runner_sends_the_file_as_standard_input() {
    let mut input = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut input, b"bundle bytes").unwrap();
    std::io::Seek::rewind(&mut input).unwrap();
    let argv = ["/bin/sh", "-c", "cat"].map(str::to_owned);
    let run = InputRunner::run(&ProcessRemoteRunner, &argv, Duration::from_secs(5), input);
    assert_eq!((run.status, run.stdout.as_str()), (0, "bundle bytes"));
}

#[test]
fn an_agterm_origin_is_sent_agterms_version_line() {
    let fixture = Fixture::new();
    let origin = Origin::new(fixture.root().join("paste"));
    let offer = PasteOffer::new(vec![], None, Some(vec![1]));
    // this build's receiver takes only its own line, so the agterm bundle is refused here
    assert_eq!(
        send(&origin, "agterm:me@box", &offer, "a.png"),
        Err("unsupported paste format".to_owned())
    );
    assert!(origin.ran.lock().unwrap()[0].0.last().unwrap().contains("agtermctl"));
}

#[test]
fn an_io_failure_reads_as_its_os_text_and_the_standard_limits_are_the_default() {
    let error = std::io::Error::from_raw_os_error(2);
    assert!(!super::super::PasteError::from(error).to_string().contains("os error"));
    assert_eq!(Limits::default(), Limits::STANDARD);
}

#[test]
fn a_windows_origin_gets_its_receive_line_and_its_paths_in_its_quotes() {
    let host = "paste-windows.example";
    crate::remote::origin::learn(host, crate::remote::origin::OriginShell::Windows);
    let fixture = Fixture::new();
    let offer = PasteOffer::new(vec![], None, Some(vec![1]));
    let mut origin = Origin::new(fixture.root().join("paste"));
    origin.answer = Some(result(
        0,
        "{\"paths\":[\"C:\\\\Users\\\\me\\\\paste\\\\0\\\\my shot.png\"]}\n",
        "",
    ));
    assert_eq!(
        send(&origin, host, &offer, "my shot.png").as_deref(),
        Ok(r#""C:\Users\me\paste\0\my shot.png""#)
    );
    let ran = origin.ran.lock().unwrap();
    assert!(!ran[0].0.last().unwrap().contains("exec "), "{:?}", ran[0].0);
}

#[cfg(unix)]
#[test]
fn a_page_gets_the_unescaped_origin_path_of_each_file_and_no_web_address() {
    let fixture = Fixture::new();
    let file = fixture.file("my report.txt", "hello");
    let origin = Origin::new(fixture.root().join("origin"));
    let offer = PasteOffer::new(
        vec![PasteUrl::Web("https://example.com".to_owned()), PasteUrl::File(file)],
        None,
        None,
    );
    let paths = send_paths(&origin, "me@box", &offer, "unused.png").unwrap();
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(paths[0].starts_with(origin.root.to_str().unwrap()) && paths[0].ends_with("/my report.txt"));
}

#[test]
fn a_reply_with_another_count_of_paths_gives_a_page_none() {
    let fixture = Fixture::new();
    let mut origin = Origin::new(fixture.root().join("paste"));
    let file = PasteOffer::new(vec![PasteUrl::File(fixture.file("a.txt", "a"))], None, None);
    let image = PasteOffer::new(vec![], None, Some(vec![1]));
    for offer in [&file, &image] {
        origin.answer = Some(result(0, "{\"paths\":[\"/a\",\"/b\"]}\n", ""));
        assert_eq!(send_paths(&origin, "me@box", offer, "a.png"), Err(MISMATCH.to_owned()));
        origin.answer = Some(result(0, "{\"paths\":[\"/a\"]}\n", ""));
        assert_eq!(send_paths(&origin, "me@box", offer, "a.png"), Ok(vec!["/a".to_owned()]));
    }
}
