//! A session server of an older protocol, for the tests of an update from one: a stub on a namespace's endpoint before
//! a real server of this build in a namespace of its own. Until [`OlderServer::grow_old`] it relays every connection as
//! it is. From then on it answers as a server of [`PROTOCOL`]: it refuses the api and attach hellos of another protocol
//! and serves its own ones, their frames renumbered for the real server. A handoff it takes runs on the real server,
//! and once that one committed the stub relays every connection as it is again. It lets the endpoint go when the real
//! server stopped, as that server would.

use std::io::{self, Read, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ngterm_session::client::Client;
use ngterm_session::endpoint::{self, Endpoint, LOCK_FILE_NAME, Stream};
use ngterm_session::protocol::{
    CAPABILITY_HANDOFF_REQUEST, Control, ControlError, ErrorCode, Frame, FrameKind, FramingError, HandoffResult, MAGIC,
    PROTOCOL_VERSION, Role, Welcome, read_frame,
};

/// v0.2.14's.
pub const PROTOCOL: u32 = 5;

struct Shared {
    front: Endpoint,
    real: Endpoint,
    /// The welcome the old server answers with; `None` while the stub relays.
    old: Mutex<Option<Welcome>>,
    stopping: AtomicBool,
}

pub struct OlderServer {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl OlderServer {
    /// Serves the namespace `front` through the server running in the namespace `real`.
    pub fn start(front: &Path, real: &Path) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            front: Endpoint::new(front),
            real: Endpoint::new(real),
            old: Mutex::new(None),
            stopping: AtomicBool::new(false),
        });
        let listener = shared.front.bind()?;
        let accepting = Arc::clone(&shared);
        let accept = thread::spawn(move || {
            while let Ok(stream) = listener.accept() {
                if accepting.stopping.load(Ordering::SeqCst) {
                    return;
                }
                let shared = Arc::clone(&accepting);
                thread::spawn(move || {
                    let _ = shared.serve(stream);
                });
            }
        });
        let watching = Arc::clone(&shared);
        let watch = thread::spawn(move || {
            while !watching.stopping.load(Ordering::SeqCst) && !watching.real_stopped() {
                thread::sleep(Duration::from_millis(20));
            }
            watching.stop();
        });
        Ok(Self {
            shared,
            threads: vec![accept, watch],
        })
    }

    /// From now on an old server, which takes handoff requests when `hands_over`.
    pub fn grow_old(&self, hands_over: bool) -> Result<(), Box<dyn std::error::Error>> {
        let api = Client::new(self.shared.real.directory())
            .api()?
            .ok_or("the real server does not run")?;
        let mut welcome = api.welcome.clone();
        if !hands_over {
            welcome
                .capabilities
                .retain(|capability| capability != CAPABILITY_HANDOFF_REQUEST);
        }
        *self.shared.old() = Some(welcome);
        Ok(())
    }
}

impl Drop for OlderServer {
    fn drop(&mut self) {
        self.shared.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Shared {
    fn old(&self) -> std::sync::MutexGuard<'_, Option<Welcome>> {
        self.old.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The real server holds its namespace's lock while it listens.
    fn real_stopped(&self) -> bool {
        std::fs::File::open(self.real.directory().join(LOCK_FILE_NAME)).is_ok_and(|lock| lock.try_lock().is_ok())
    }

    fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // the accept loop sees the stop with its next connection
        let _wake = self.front.connect_timeout(Duration::from_secs(1));
    }

    fn serve(&self, stream: Stream) -> Result<(), FramingError> {
        let hello = read_frame(&mut &stream)?;
        let Control::Hello(said) = hello.control()? else {
            return Ok(());
        };
        let old = self.old().clone();
        let Some(mut welcome) = old else {
            return self.relay(stream, &hello);
        };
        if said.role == Role::Control {
            return self.hand_over(&stream, &hello, welcome);
        }
        if hello.protocol == PROTOCOL {
            return self.renumber(&stream, &hello);
        }
        welcome.error = Some(ControlError::new(
            ErrorCode::ProtocolMismatch,
            format!(
                "client protocol {} is newer than server protocol {PROTOCOL}; the server predates this build and must \
                 hand its sessions over or be restarted",
                hello.protocol
            ),
        ));
        write_frame(&stream, PROTOCOL, &control(&Control::Welcome(welcome))?)
    }

    /// The old server's control role: a handoff of the real server's sessions, when it takes one.
    fn hand_over(&self, stream: &Stream, hello: &Frame, welcome: Welcome) -> Result<(), FramingError> {
        let takes = welcome
            .capabilities
            .iter()
            .any(|capability| capability == CAPABILITY_HANDOFF_REQUEST);
        write_frame(stream, PROTOCOL, &control(&Control::Welcome(welcome))?)?;
        let request = read_frame(&mut &*stream)?;
        if !takes {
            return Ok(());
        }
        let real = self.real.connect()?;
        write_frame(&real, PROTOCOL_VERSION, hello)?;
        read_frame(&mut &real)?;
        write_frame(&real, PROTOCOL_VERSION, &request)?;
        let answer = read_frame(&mut &real)?;
        if matches!(answer.control()?, Control::HandoffResult(HandoffResult(Ok(())))) {
            *self.old() = None;
        }
        write_frame(stream, PROTOCOL, &answer)
    }

    /// The old server's own protocol, whose frames the real server reads as its own.
    fn renumber(&self, stream: &Stream, hello: &Frame) -> Result<(), FramingError> {
        let real = self.real.connect()?;
        write_frame(&real, PROTOCOL_VERSION, hello)?;
        write_frame(stream, PROTOCOL, &read_frame(&mut &real)?)?;
        loop {
            write_frame(&real, PROTOCOL_VERSION, &read_frame(&mut &*stream)?)?;
            write_frame(stream, PROTOCOL, &read_frame(&mut &real)?)?;
        }
    }

    /// Both directions as they come, until either side closes.
    fn relay(&self, stream: Stream, hello: &Frame) -> Result<(), FramingError> {
        let real = Arc::new(self.real.connect()?);
        write_frame(&real, hello.protocol, hello)?;
        let client = Arc::new(stream);
        let (from, to) = (Arc::clone(&real), Arc::clone(&client));
        let back = thread::spawn(move || copy(&from, &to));
        copy(&client, &real);
        let _ = back.join();
        Ok(())
    }
}

fn copy(from: &Stream, to: &Stream) {
    let mut bytes = vec![0; 64 * 1024];
    while let Ok(read) = (&*from).read(&mut bytes) {
        if read == 0 || (&*to).write_all(&bytes[..read]).is_err() {
            break;
        }
    }
    endpoint::close(to);
}

fn control(operation: &Control) -> Result<Frame, FramingError> {
    let payload = serde_json::to_vec(operation).map_err(|error| FramingError::Malformed(error.to_string()))?;
    Ok(Frame {
        protocol: PROTOCOL,
        kind: FrameKind::Control,
        payload,
    })
}

/// `frame`, which fits one frame, with `protocol` in its header.
fn write_frame(mut stream: &Stream, protocol: u32, frame: &Frame) -> Result<(), FramingError> {
    let kind: u32 = if frame.kind == FrameKind::Control { 1 } else { 2 };
    let length = u32::try_from(frame.payload.len()).map_err(io::Error::other)?;
    let mut bytes = MAGIC.to_vec();
    for word in [protocol, kind, length] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend(&frame.payload);
    stream.write_all(&bytes)?;
    Ok(())
}
