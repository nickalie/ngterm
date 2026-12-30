use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::remote::page_serve::{PageServeFrame, decode, encode};

/// What the origin got, and whether its helper takes more.
#[derive(Clone, Default)]
struct Origin(Rc<RefCell<(Vec<PageServeFrame>, bool)>>);

impl ChannelLink for Origin {
    fn send(&self, line: Vec<u8>) -> bool {
        let mut state = self.0.borrow_mut();
        state.0.push(decode(line.strip_suffix(b"\n").unwrap()).unwrap());
        !state.1
    }

    fn stop(&self) {
        self.0.borrow_mut().1 = true;
    }
}

struct Page {
    link: PageLink,
    permits: Arc<Permits>,
    origin: Origin,
}

type Answers<T> = Rc<RefCell<Vec<T>>>;

/// Where an answer goes, and what came.
fn answers<T: 'static>() -> (Answers<T>, Box<dyn FnOnce(T)>) {
    let kept = Answers::default();
    let into = Rc::clone(&kept);
    (kept, Box::new(move |answer| into.borrow_mut().push(answer)))
}

impl Page {
    fn new() -> Self {
        let (permits, origin) = (ReplicaChannel::permits(), Origin::default());
        Self {
            link: PageLink::new(Box::new(origin.clone()), Arc::clone(&permits), 0),
            permits,
            origin,
        }
    }

    /// The origin answers `frame`; whether the channel ended.
    fn says(&mut self, frame: &PageServeFrame) -> bool {
        assert!(self.permits.try_take());
        let line = encode(frame).unwrap();
        self.link.receive(line.strip_suffix(b"\n").unwrap_or(&line)).run()
    }

    fn asked(&self) -> i64 {
        self.origin.0.borrow().0.last().expect("a frame").id()
    }

    fn body(&mut self, id: i64, data: &[u8]) {
        let mime_type = "text/css".to_owned();
        assert!(!self.says(&PageServeFrame::Head { id, mime_type }));
        assert!(!self.says(&PageServeFrame::Chunk {
            id,
            data: data.to_vec()
        }));
        assert!(!self.says(&PageServeFrame::End { id }));
    }
}

#[test]
fn a_whole_read_answers_with_its_type_and_bytes() {
    let mut page = Page::new();
    let (got, answer) = answers();
    assert!(!page.link.fetch("/a.css", 0, answer).run());
    let id = page.asked();
    page.body(id, b"a{}");
    let whole = PageResource {
        mime_type: "text/css".to_owned(),
        body: b"a{}".to_vec(),
    };
    assert_eq!(*got.borrow(), [Ok(whole)]);
}

#[test]
fn a_read_past_its_cap_fails_and_is_withdrawn() {
    let mut page = Page::new();
    let (got, answer) = answers();
    let failures = ContentFailures {
        too_large: "too big".to_owned(),
        unreadable: "gone".to_owned(),
    };
    assert!(!page.link.read("/a.md", 0, (2, failures.clone()), answer).run());
    let id = page.asked();
    page.says(&PageServeFrame::Head {
        id,
        mime_type: "text/plain".to_owned(),
    });
    page.says(&PageServeFrame::Chunk {
        id,
        data: b"abc".to_vec(),
    });
    assert_eq!(*got.borrow(), [Err("too big".to_owned())]);
    assert_eq!(page.origin.0.borrow().0.last(), Some(&PageServeFrame::Cancel { id }));

    let (refused, answer) = answers();
    assert!(!page.link.read("/b.md", 0, (2, failures), answer).run());
    let id = page.asked();
    page.says(&PageServeFrame::Failure {
        id,
        error: "not a file of this page".to_owned(),
    });
    assert_eq!(*refused.borrow(), [Err("not a file of this page: /b.md".to_owned())]);
}

#[test]
fn a_log_tail_answers_its_end_or_no_change() {
    let mut page = Page::new();
    let stamp = FileStamp {
        identity: (1, 2),
        size: 3,
        modified: (4, 5),
    };
    let (got, answer) = answers();
    assert!(!page.link.log_tail(None, answer).run());
    let id = page.asked();
    page.says(&PageServeFrame::LogHead { id, stamp, offset: 7 });
    page.says(&PageServeFrame::Chunk {
        id,
        data: b"end".to_vec(),
    });
    page.says(&PageServeFrame::End { id });
    let read = TailRead {
        data: b"end".to_vec(),
        offset: 7,
        stamp,
    };
    assert_eq!(got.borrow_mut().pop(), Some(Ok(Some(read))));

    let (same, answer) = answers();
    assert!(!page.link.log_tail(Some(stamp), answer).run());
    let id = page.asked();
    page.says(&PageServeFrame::LogUnchanged { id });
    assert_eq!(same.borrow_mut().pop(), Some(Ok(None)));
}

#[test]
fn a_bridge_request_resolves_with_the_origins_result_or_its_refusal() {
    let mut page = Page::new();
    for (response, expected) in [
        (r#"{"ok":true,"result":{"text":"x"}}"#, true),
        (r#"{"ok":false,"error":"no such session"}"#, false),
    ] {
        let (got, answer) = answers::<Result<serde_json::Value, String>>();
        assert!(!page.link.bridge(r#"{"cmd":"tree"}"#, answer).run());
        let id = page.asked();
        page.says(&PageServeFrame::Reply {
            id,
            response: response.to_owned(),
        });
        let got = got.borrow_mut().pop().expect("an answer");
        assert_eq!(got.is_ok(), expected, "{got:?}");
    }
}

#[test]
fn a_new_load_withdraws_the_reads_of_the_old_one() {
    let mut page = Page::new();
    let (got, answer) = answers();
    assert!(!page.link.fetch("/a.css", 0, answer).run());
    assert!(page.link.moved_to(0).is_none());
    assert!(!page.link.moved_to(1).expect("a move").run());
    assert_eq!(*got.borrow(), [Err("cancelled".to_owned())]);
}

#[test]
fn a_closed_channel_fails_every_call_and_ends_the_page() {
    let mut page = Page::new();
    let (read, answer) = answers();
    assert!(!page.link.fetch("/a.css", 0, answer).run());
    assert!(page.link.close("gone").run());
    let (late, answer) = answers();
    assert!(!page.link.fetch("/b.css", 0, answer).run());
    let (call, answer) = answers();
    assert!(!page.link.bridge("{}", answer).run());
    let (log, answer) = answers();
    assert!(!page.link.log_tail(None, answer).run());
    assert!(read.borrow()[0].is_err() && late.borrow()[0].is_err() && call.borrow()[0].is_err());
    assert_eq!(*log.borrow(), [Err(ChannelFailure::Closed)]);
}
