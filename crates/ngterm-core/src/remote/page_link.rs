//! The calls that wait on a handed-over page's channel, on the machine that shows the page: whole and bounded file
//! reads, a log's end and the page's bridge requests, each answered once. Toolkit-neutral, over
//! [`super::page_channel::ReplicaChannel`]: the owner feeds it the lines its helper reads and runs what each call
//! [`Settled`] once it holds no borrow of its own state, since an answer may call back into the owner.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::page_channel::{
    ChannelEvent, ChannelFailure, ChannelLink, NOT_A_LOG, Permits, Pull, ReplicaChannel, RequestId,
};
use crate::bounded_file::{FileStamp, TailRead};

/// The MIME type of an answer that named none.
const OCTET_STREAM: &str = "application/octet-stream";
/// The most a log tail's answer carries: the tail window and the byte before it.
const MAX_LOG_TAIL: usize = crate::html::text_page::MAX_TAIL_BYTES + 1;

/// A file the origin served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageResource {
    pub mime_type: String,
    pub body: Vec<u8>,
}

/// Where a replica's file read is answered: called once, on the main loop.
pub type FetchAnswer = Box<dyn FnOnce(Result<PageResource, String>)>;
/// Where a content replica's bounded read is answered: the bytes, or the failure worded for the page.
pub type ContentAnswer = Box<dyn FnOnce(Result<Vec<u8>, String>)>;

/// How a content replica's bounded read words its failures as the local probe of its kind would (upstream's
/// `fetchReplica`'s `local`); an origin's refusal keeps the origin's own reason instead, with the path.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContentFailures {
    pub too_large: String,
    pub unreadable: String,
}

/// A bounded read: its cap and how its failures are worded.
struct Bounded {
    limit: usize,
    path: String,
    failures: ContentFailures,
}

/// Who a read in flight answers.
enum Reply {
    Whole(FetchAnswer),
    Bounded(Bounded, ContentAnswer),
}

impl Reply {
    /// Answers with what the read got: the whole body, or the failure, worded for a bounded read.
    fn answer(self, result: Result<PageResource, ChannelFailure>) {
        match self {
            Self::Whole(answer) => answer(result.map_err(|failure| failure.to_string())),
            Self::Bounded(bounded, answer) => answer(match result {
                Ok(resource) => Ok(resource.body),
                Err(ChannelFailure::Refused(reason)) => Err(format!("{reason}: {}", bounded.path)),
                Err(ChannelFailure::TooLarge) => Err(bounded.failures.too_large),
                Err(_) => Err(bounded.failures.unreadable),
            }),
        }
    }

    fn limit(&self) -> Option<usize> {
        match self {
            Self::Whole(_) => None,
            Self::Bounded(bounded, _) => Some(bounded.limit),
        }
    }
}
/// Where a replica's bridge request is answered: the result the page's promise resolves with, or its rejection.
pub type BridgeAnswer = Box<dyn FnOnce(Result<serde_json::Value, String>)>;
/// Where a log page's tail read is answered: its file's end, `None` while the file keeps the stamp it named, or why
/// the read failed.
pub type LogTailAnswer = Box<dyn FnOnce(Result<Option<TailRead>, ChannelFailure>)>;

/// A log tail read in flight: the head once it came, the bytes so far.
struct LogFetch {
    head: Option<(FileStamp, u64)>,
    unchanged: bool,
    body: Vec<u8>,
    answer: LogTailAnswer,
}

impl LogFetch {
    fn result(self, result: Result<(), ChannelFailure>) -> (LogTailAnswer, Result<Option<TailRead>, ChannelFailure>) {
        let Self {
            head,
            unchanged,
            body,
            answer,
        } = self;
        let read = result.and_then(|()| match head {
            _ if unchanged => Ok(None),
            Some((stamp, offset)) => Ok(Some(TailRead {
                data: body,
                offset,
                stamp,
            })),
            None => Err(ChannelFailure::Refused(NOT_A_LOG.to_owned())),
        });
        (answer, read)
    }
}

/// A read in flight.
struct Fetch {
    mime_type: Option<String>,
    body: Vec<u8>,
    reply: Reply,
}

/// A page's channel and the calls waiting on it.
pub struct PageLink {
    channel: ReplicaChannel,
    /// The page load the channel's requests are made for.
    revision: u64,
    fetches: HashMap<RequestId, Fetch>,
    logs: HashMap<RequestId, LogFetch>,
    bridges: HashMap<RequestId, BridgeAnswer>,
}

impl fmt::Debug for PageLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageLink")
            .field("channel", &self.channel)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

/// What a call on a link leaves to do once the owner's state is let go: the answers to call, and whether the channel
/// ended.
#[derive(Default)]
#[must_use]
pub struct Settled {
    fetches: Vec<(Reply, Result<PageResource, ChannelFailure>)>,
    logs: Vec<(LogTailAnswer, Result<Option<TailRead>, ChannelFailure>)>,
    bridges: Vec<(BridgeAnswer, Result<serde_json::Value, String>)>,
    /// The reads past their cap, to withdraw on the origin.
    overgrown: Vec<RequestId>,
    closed: bool,
}

impl Settled {
    /// Calls the answers; whether the channel ended, which ends its page.
    #[must_use]
    pub fn run(self) -> bool {
        for (reply, result) in self.fetches {
            reply.answer(result);
        }
        for (answer, result) in self.logs {
            answer(result);
        }
        for (answer, result) in self.bridges {
            answer(result);
        }
        self.closed
    }
}

impl PageLink {
    /// A link over `link`, its reader bounded by `permits`, for a page that loads `revision` now.
    #[must_use]
    pub fn new(link: Box<dyn ChannelLink>, permits: Arc<Permits>, revision: u64) -> Self {
        Self {
            channel: ReplicaChannel::new(link, permits),
            revision,
            fetches: HashMap::new(),
            logs: HashMap::new(),
            bridges: HashMap::new(),
        }
    }

    /// Asks the origin for its file at `path`, whole, for the page load `revision`.
    pub fn fetch(&mut self, path: &str, revision: u64, answer: FetchAnswer) -> Settled {
        self.ask(path, revision, Reply::Whole(answer))
    }

    /// Asks the origin for its file at `path` under `limit` bytes: reading stops once the bytes pass it, which fails the
    /// read as `failures.too_large` and withdraws it on the origin. The origin's refusal answers as its reason with the
    /// path, every other failure as `failures.unreadable`.
    pub fn read(
        &mut self,
        path: &str,
        revision: u64,
        (limit, failures): (usize, ContentFailures),
        answer: ContentAnswer,
    ) -> Settled {
        let bounded = Bounded {
            limit,
            path: path.to_owned(),
            failures,
        };
        self.ask(path, revision, Reply::Bounded(bounded, answer))
    }

    fn ask(&mut self, path: &str, revision: u64, reply: Reply) -> Settled {
        match self.channel.fetch(path, revision) {
            Ok((request, events)) => {
                let fetch = Fetch {
                    mime_type: None,
                    body: Vec::new(),
                    reply,
                };
                self.fetches.insert(request, fetch);
                self.settle(events)
            }
            Err(failure) => Settled {
                fetches: vec![(reply, Err(failure))],
                ..Settled::default()
            },
        }
    }

    /// Asks the origin for its log's end, unless the file still has `stamp`.
    pub fn log_tail(&mut self, stamp: Option<FileStamp>, answer: LogTailAnswer) -> Settled {
        match self.channel.log_tail(stamp) {
            Ok((request, events)) => {
                let log = LogFetch {
                    head: None,
                    unchanged: false,
                    body: Vec::new(),
                    answer,
                };
                self.logs.insert(request, log);
                self.settle(events)
            }
            Err(failure) => Settled {
                logs: vec![(answer, Err(failure))],
                ..Settled::default()
            },
        }
    }

    /// Relays the request the page sent, as the raw JSON it sent, to the origin, which fills the defaults and acts there.
    pub fn bridge(&mut self, body: &str, answer: BridgeAnswer) -> Settled {
        match self.channel.bridge(body) {
            Ok((request, events)) => {
                self.bridges.insert(request, answer);
                self.settle(events)
            }
            Err(failure) => Settled {
                bridges: vec![(answer, Err(failure.to_string()))],
                ..Settled::default()
            },
        }
    }

    /// One line the helper read, holding the permit its reader took.
    pub fn receive(&mut self, line: &[u8]) -> Settled {
        let events = self.channel.receive(line);
        self.settle(events)
    }

    /// Ends the channel; every call still waiting fails.
    pub fn close(&mut self, reason: &str) -> Settled {
        let events = self.channel.close(reason);
        self.settle(events)
    }

    /// The page loads `revision` now: the reads of an earlier load are withdrawn. `None` when it already did.
    pub fn moved_to(&mut self, revision: u64) -> Option<Settled> {
        if revision <= self.revision {
            return None;
        }
        self.revision = revision;
        let events = self.channel.revision_moved(revision);
        Some(self.settle(events))
    }

    fn settle(&mut self, events: Vec<ChannelEvent>) -> Settled {
        let mut settled = Settled::default();
        self.apply(events, &mut settled);
        // a cancel the helper refuses closes the channel, which settles as any close does
        while let Some(overgrown) = settled.overgrown.pop() {
            let events = self.channel.cancel(overgrown);
            self.apply(events, &mut settled);
        }
        settled
    }

    /// Applies `events` to the calls waiting here.
    fn apply(&mut self, events: Vec<ChannelEvent>, settled: &mut Settled) {
        for event in events {
            match event {
                ChannelEvent::Head { id, mime_type } => {
                    if let Some(fetch) = self.fetches.get_mut(&id) {
                        fetch.mime_type = Some(mime_type);
                    }
                }
                ChannelEvent::LogHead { id, stamp, offset } => {
                    if let Some(log) = self.logs.get_mut(&id) {
                        log.head = Some((stamp, offset));
                    }
                }
                ChannelEvent::LogUnchanged { id } => {
                    if let Some(log) = self.logs.get_mut(&id) {
                        log.unchanged = true;
                    }
                }
                ChannelEvent::Data { id } => self.drain(id, settled),
                ChannelEvent::Finished { id, result } => self.finish(id, result, settled),
                ChannelEvent::Reply { id, result } => {
                    if let Some(answer) = self.bridges.remove(&id) {
                        let result = result
                            .map_err(|error| error.to_string())
                            .and_then(|raw| crate::html::bridge::shape_raw_reply(&raw));
                        settled.bridges.push((answer, result));
                    }
                }
                ChannelEvent::Closed { .. } => settled.closed = true,
            }
        }
    }

    /// Takes every chunk of read `id` that waits: the page consumes them at once into the answer it builds. A bounded
    /// read stops once its bytes pass the cap: it fails as too large, and the read is withdrawn on the origin.
    fn drain(&mut self, id: RequestId, settled: &mut Settled) {
        loop {
            match self.channel.pull(id) {
                Pull::Chunk(chunk) => {
                    if self.overgrown_log(id, chunk.as_slice()) {
                        self.finish(id, Err(ChannelFailure::TooLarge), settled);
                        settled.overgrown.push(id);
                        return;
                    }
                    let Some(fetch) = self.fetches.get_mut(&id) else {
                        continue;
                    };
                    fetch.body.extend(chunk);
                    if fetch.reply.limit().is_some_and(|limit| fetch.body.len() > limit) {
                        self.finish(id, Err(ChannelFailure::TooLarge), settled);
                        settled.overgrown.push(id);
                        return;
                    }
                }
                Pull::Done(result) => {
                    self.finish(id, result, settled);
                    return;
                }
                Pull::Wait => return,
            }
        }
    }

    /// Takes `chunk` into log tail `id`'s bytes, when `id` is a log tail: whether they now pass what an answer carries.
    fn overgrown_log(&mut self, id: RequestId, chunk: &[u8]) -> bool {
        let Some(log) = self.logs.get_mut(&id) else {
            return false;
        };
        log.body.extend_from_slice(chunk);
        log.body.len() > MAX_LOG_TAIL
    }

    fn finish(&mut self, id: RequestId, result: Result<(), ChannelFailure>, settled: &mut Settled) {
        if let Some(log) = self.logs.remove(&id) {
            settled.logs.push(log.result(result));
            return;
        }
        let Some(fetch) = self.fetches.remove(&id) else {
            return;
        };
        let result = result.map(|()| PageResource {
            mime_type: fetch.mime_type.unwrap_or_else(|| OCTET_STREAM.to_owned()),
            body: fetch.body,
        });
        settled.fetches.push((fetch.reply, result));
    }
}

#[cfg(test)]
mod tests;
