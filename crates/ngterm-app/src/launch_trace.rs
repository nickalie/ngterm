//! Launch milestones (upstream's `LaunchTrace`, #1080): each stage of a launch logged once per process under the
//! [`TARGET`] `tracing` target, so a launch that stops short (no window, no control socket) shows in the log which
//! stage it never reached. Upstream marks its `SwiftUI` and `AppKit` stages; a frontend here marks its own, on every OS.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, OnceLock, PoisonError};

/// The `tracing` target the milestones are logged under: `NGTERM_LOG=launch=info` keeps them alone.
pub const TARGET: &str = "launch";

/// A launch's milestones, in the order a launch reaches them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// The process started: the log is set up and nothing else ran.
    InitEntry,
    /// The launch claimed its instance and state directory and hands over to the UI toolkit.
    InitExit,
    /// The toolkit runs the app's launch.
    DidFinishLaunchingEntry,
    /// The control socket's start finished; its detail says whether it is bound.
    Socket,
    /// The launch ran to its end; its detail counts the windows to present.
    DidFinishLaunchingExit,
    /// The first terminal window opened.
    WindowRegistered,
}

impl Stage {
    /// The stage's name in the log line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::InitEntry => "init entry",
            Self::InitExit => "init exit",
            Self::DidFinishLaunchingEntry => "did finish launching entry",
            Self::Socket => "socket",
            Self::DidFinishLaunchingExit => "did finish launching exit",
            Self::WindowRegistered => "window registered",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

type Sink = Box<dyn Fn(Stage, &str) + Send + Sync>;

/// Hands each stage to its sink the first time it is marked, never again.
pub struct LaunchTrace {
    seen: Mutex<HashSet<Stage>>,
    sink: Sink,
}

impl LaunchTrace {
    /// A trace that hands each first mark to `sink`.
    pub fn new(sink: impl Fn(Stage, &str) + Send + Sync + 'static) -> Self {
        Self {
            seen: Mutex::new(HashSet::new()),
            sink: Box::new(sink),
        }
    }

    /// A trace that logs each first mark at `info` under [`TARGET`].
    #[must_use]
    pub fn logging() -> Self {
        Self::new(|stage, detail| tracing::info!(target: TARGET, "{stage} {detail}"))
    }

    /// Marks `stage` with `detail`; a stage already marked logs nothing.
    pub fn mark(&self, stage: Stage, detail: &str) {
        let first = self.seen.lock().unwrap_or_else(PoisonError::into_inner).insert(stage);
        if first {
            (self.sink)(stage, detail);
        }
    }
}

/// Marks `stage` on the process's own logging trace.
pub fn mark(stage: Stage, detail: &str) {
    static TRACE: OnceLock<LaunchTrace> = OnceLock::new();
    TRACE.get_or_init(LaunchTrace::logging).mark(stage, detail);
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn each_stage_reaches_the_sink_once_with_its_first_detail() {
        let marks = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&marks);
        let trace = LaunchTrace::new(move |stage, detail| seen.lock().unwrap().push(format!("{stage} {detail}")));
        trace.mark(Stage::InitEntry, "");
        trace.mark(Stage::Socket, "bound=true");
        trace.mark(Stage::Socket, "bound=false");
        trace.mark(Stage::InitEntry, "again");
        trace.mark(Stage::WindowRegistered, "");
        assert_eq!(
            *marks.lock().unwrap(),
            ["init entry ", "socket bound=true", "window registered "]
        );
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_logging_trace_writes_under_the_launch_target() {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(format!("{TARGET}=info"))
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let trace = LaunchTrace::logging();
            trace.mark(Stage::Socket, "bound=true");
            trace.mark(Stage::Socket, "bound=true");
        });
        let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert_eq!(log.matches("launch: socket bound=true").count(), 1, "{log}");
        assert!(log.contains(" INFO "), "{log}");
    }
}
