//! Bridges a streaming control command between a pair of descriptors and the app's socket (upstream's
//! `agtermctlKit/StreamBridge.swift`): the request goes out, its one ordinary reply comes back, and after an `ok`
//! everything is copied both ways untouched.
//!
//! `ngtermctl live present` runs it on the origin under the viewer's ssh, so the output is what the viewer parses:
//! only frames are ever written to it.
//!
//! An app that ends the stream refuses what the viewer still sends, with its last frames (`ended`) unread in the
//! socket. A refused write thus stops only the reads of the input: the socket side copies what the app left and ends
//! at its end, as upstream's does.
//!
//! On Unix the side reading the input waits in `poll` on it and on a cancel pipe, which the socket side ending
//! wakes. Windows has no `poll` for pipes or consoles: the input is read on a thread of its own, which the socket
//! side ending stops with `CancelSynchronousIo`. A console on either end is put in VT mode for the bridge's life
//! (raw input with `ENABLE_VIRTUAL_TERMINAL_INPUT`, output with `ENABLE_VIRTUAL_TERMINAL_PROCESSING`), so its bytes
//! pass untouched and nothing echoes into the frames, and is put back on every way out; the stream carries frames,
//! not a screen, so a console's resize means nothing to it.

use std::fs::File;
#[cfg(windows)]
use std::io::Read;
use std::io::{self, ErrorKind, Write};
use std::net::Shutdown;
use std::thread;

use ngterm_proto::{MAX_REQUEST_LINE_BYTES, Request, Response};

use crate::client::{self, Connection};
#[cfg(unix)]
use crate::read_wake::{ReadWake, Source};

/// How much one read takes.
const CHUNK_BYTES: usize = 16 * 1024;

/// The socket to the app, and the files the other side's frames come in on and go out to.
#[derive(Debug)]
pub struct StreamBridge {
    socket: Connection,
    input: File,
    output: File,
}

impl StreamBridge {
    /// A bridge over `socket`, reading the other side from `input` and writing it to `output`. The pump works on
    /// duplicates of both.
    #[must_use]
    pub fn new(socket: Connection, input: File, output: File) -> Self {
        Self { socket, input, output }
    }

    /// A bridge over `socket` and duplicates of the process's stdin and stdout, which stay open.
    ///
    /// # Errors
    ///
    /// Either could not be duplicated.
    pub fn over_stdio(socket: Connection) -> Result<Self, String> {
        let duplicated = stdio_file(&io::stdin()).and_then(|input| Ok((input, stdio_file(&io::stdout())?)));
        let (input, output) =
            duplicated.map_err(|error| format!("no stdin or stdout: {}", client::os_message(&error)))?;
        Ok(Self::new(socket, input, output))
    }

    /// Sends `request` and reads its reply, having written nothing to the output either way.
    ///
    /// # Errors
    ///
    /// The server's refusal, or why no reply came.
    pub fn open(&self, request: &Request) -> Result<(), String> {
        let mut line = serde_json::to_vec(request).map_err(|error| format!("could not encode the request: {error}"))?;
        line.push(b'\n');
        client::send_all(&self.socket, &line).map_err(|_| "could not send the request".to_owned())?;
        // a byte at a time: a frame can sit right behind the reply in the same packet
        let reply = client::read_socket_line(&self.socket, MAX_REQUEST_LINE_BYTES)
            .ok_or_else(|| "the app closed the connection without answering".to_owned())?;
        let response: Response =
            serde_json::from_slice(&reply).map_err(|error| format!("could not decode the reply: {error}"))?;
        if response.ok {
            Ok(())
        } else {
            Err(response
                .error
                .unwrap_or_else(|| "the app refused the stream".to_owned()))
        }
    }

    /// Copies both ways until either side ends. The input ending shuts the socket down, which is how the app learns
    /// the viewer went away; the socket ending returns. Both directions have stopped by the time this returns.
    #[cfg(unix)]
    pub fn pump(&self) {
        let (Ok(input), Ok(output)) = (self.input.try_clone(), self.output.try_clone()) else {
            return;
        };
        // the shutdown alone does not reliably end the socket side's read on macOS, so the input's end also wakes it
        let Ok(wake) = ReadWake::new() else {
            return;
        };
        let socket = &self.socket;
        thread::scope(|scope| {
            let upstream = thread::Builder::new()
                .name("ngtermctl.stream.upstream".to_owned())
                .spawn_scoped(scope, || {
                    let end = copy_until_woken(&wake, &input, |bytes| client::send_all(socket, bytes).is_ok());
                    if end == CopyEnd::Source {
                        let _ = socket.shutdown(Shutdown::Both);
                        wake.wake();
                    }
                });
            let mut output = &output;
            copy_until_woken(&wake, socket, |bytes| output.write_all(bytes).is_ok());
            wake.wake();
            if let Ok(upstream) = upstream {
                let _ = upstream.join();
            }
        });
    }
}

/// A duplicate of a standard stream, owned, so closing it leaves the stream open.
#[cfg(unix)]
fn stdio_file(stream: &impl std::os::fd::AsFd) -> io::Result<File> {
    stream.as_fd().try_clone_to_owned().map(File::from)
}

/// A duplicate of a standard stream, owned, so closing it leaves the stream open.
#[cfg(windows)]
fn stdio_file(stream: &impl std::os::windows::io::AsHandle) -> io::Result<File> {
    stream.as_handle().try_clone_to_owned().map(File::from)
}

/// What ended a [`copy_until_woken`].
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyEnd {
    /// The source ended or failed.
    Source,
    /// The sink refused what was read.
    Sink,
    Woken,
}

/// Hands what `source` reads to `sink` until either ends or `wake` is woken.
#[cfg(unix)]
fn copy_until_woken(wake: &ReadWake, source: impl Source + Copy, mut sink: impl FnMut(&[u8]) -> bool) -> CopyEnd {
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    loop {
        let count = match wake.read(source, &mut chunk) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Ok(0) if wake.is_woken() => return CopyEnd::Woken,
            Ok(0) | Err(_) => return CopyEnd::Source,
            Ok(count) => count,
        };
        if !sink(&chunk[..count]) {
            return CopyEnd::Sink;
        }
    }
}

/// Copies the socket to `destination` until either ends.
#[cfg(windows)]
fn copy(mut socket: &Connection, mut destination: File) {
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    loop {
        let count = match socket.read(&mut chunk) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Ok(count) => count,
            Err(_) => 0,
        };
        if count == 0 || destination.write_all(&chunk[..count]).is_err() {
            return;
        }
    }
}

#[cfg(windows)]
impl StreamBridge {
    /// Copies both ways until either side ends. The input ending shuts the socket down, which is how the app learns
    /// the viewer went away; the socket ending returns. Both directions have stopped by the time this returns.
    pub fn pump(&self) {
        let (Ok(input), Ok(output), Ok(socket)) =
            (self.input.try_clone(), self.output.try_clone(), self.socket.try_clone())
        else {
            return;
        };
        let _console = windows::ConsoleModes::vt(&self.input, &self.output);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let upstream = {
            let stop = std::sync::Arc::clone(&stop);
            thread::Builder::new()
                .name("ngtermctl.stream.upstream".to_owned())
                .spawn(move || copy_until_stopped(input, &socket, &stop))
        };
        copy(&self.socket, output);
        if let Ok(upstream) = upstream
            && windows::stop_reader(&upstream, &stop)
        {
            let _ = upstream.join();
        }
    }
}

/// Copies `source` to the socket until `source` ends, which shuts the socket down, or the socket refuses a write or
/// `stop` is set, which just stop; a read the stop cancelled ends it too.
#[cfg(windows)]
fn copy_until_stopped(mut source: File, socket: &Connection, stop: &std::sync::atomic::AtomicBool) {
    use std::sync::atomic::Ordering;
    let mut chunk = vec![0_u8; CHUNK_BYTES];
    while !stop.load(Ordering::SeqCst) {
        let count = match source.read(&mut chunk) {
            Err(error) if error.kind() == ErrorKind::Interrupted && !stop.load(Ordering::SeqCst) => continue,
            Ok(count) => count,
            Err(_) => 0,
        };
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if count == 0 {
            let _ = socket.shutdown(Shutdown::Both);
            return;
        }
        if client::send_all(socket, &chunk[..count]).is_err() {
            return;
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::os::windows::io::AsRawHandle as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
        ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
        SetConsoleMode,
    };
    use windows_sys::Win32::System::IO::CancelSynchronousIo;

    /// How long [`stop_reader`] keeps cancelling a read that will not end before it leaves the thread to the
    /// process's exit.
    const STOP_DRAIN: Duration = Duration::from_secs(2);

    /// Sets `stop`, then cancels the reader's blocking read until the thread is done, and says whether it is: a
    /// cancel that lands before the read starts is lost, and the flag alone cannot end a read already waiting. A
    /// read no cancel ends (a device that does not take one) is left past [`STOP_DRAIN`], its thread unjoined.
    pub(super) fn stop_reader(reader: &JoinHandle<()>, stop: &AtomicBool) -> bool {
        stop.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + STOP_DRAIN;
        while !reader.is_finished() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            // SAFETY: the thread's handle stays open while its `JoinHandle` lives; a thread with no read pending
            // fails the call, which changes nothing.
            unsafe { CancelSynchronousIo(reader.as_raw_handle()) };
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// The consoles' modes before the bridge changed them, put back on drop.
    pub(super) struct ConsoleModes {
        saved: Vec<(File, CONSOLE_MODE)>,
    }

    impl ConsoleModes {
        /// Raw VT input on `input` and VT output on `output`, for whichever of them is a console.
        pub(super) fn vt(input: &File, output: &File) -> Self {
            let mut saved = Vec::new();
            let raw_input = |mode: CONSOLE_MODE| {
                (mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                    | ENABLE_VIRTUAL_TERMINAL_INPUT
            };
            let vt_output = |mode: CONSOLE_MODE| {
                mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN
            };
            for (file, change) in [
                (input, &raw_input as &dyn Fn(CONSOLE_MODE) -> CONSOLE_MODE),
                (output, &vt_output),
            ] {
                let Ok(file) = file.try_clone() else {
                    continue;
                };
                let mut mode: CONSOLE_MODE = 0;
                // SAFETY: the handle is open; a handle that is not a console fails the call.
                if unsafe { GetConsoleMode(file.as_raw_handle(), &raw mut mode) } == 0 {
                    continue;
                }
                // SAFETY: as above, a console handle and a mode built from its own.
                if unsafe { SetConsoleMode(file.as_raw_handle(), change(mode)) } != 0 {
                    saved.push((file, mode));
                }
            }
            Self { saved }
        }
    }

    impl Drop for ConsoleModes {
        fn drop(&mut self) {
            for (file, mode) in &self.saved {
                // SAFETY: the console handle the mode was read from, still open.
                unsafe { SetConsoleMode(file.as_raw_handle(), *mode) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Read};
    use std::sync::mpsc;
    use std::time::Duration;

    use ngterm_proto::Command;
    use ngterm_proto::command::LiveCmd;

    use super::*;

    fn present() -> Request {
        Request {
            cmd: Command::Live(LiveCmd::Present),
            target: Some("S".to_owned()),
            args: None,
        }
    }

    /// A bridge between a socket pair and two pipes: the app's end, the viewer's writer and the viewer's reader.
    struct Rig {
        app: Connection,
        viewer_in: io::PipeWriter,
        viewer_out: io::BufReader<io::PipeReader>,
        bridge: StreamBridge,
        _ends: (io::PipeReader, io::PipeWriter),
    }

    /// A pipe end as the file the bridge takes.
    #[cfg(unix)]
    fn file(end: impl Into<std::os::fd::OwnedFd>) -> File {
        File::from(end.into())
    }

    #[cfg(windows)]
    fn file(end: impl Into<std::os::windows::io::OwnedHandle>) -> File {
        File::from(end.into())
    }

    fn rig() -> Rig {
        // the bridge takes the client's end, as it connects in the CLI: a server end's shutdown disconnects a Windows
        // pipe, dropping what the client had not read yet
        let (app, bridge_side) = ngterm_server::endpoint::pair().unwrap();
        let (input_reader, viewer_in) = io::pipe().unwrap();
        let (viewer_out, output_writer) = io::pipe().unwrap();
        let bridge = StreamBridge::new(
            bridge_side,
            file(input_reader.try_clone().unwrap()),
            file(output_writer.try_clone().unwrap()),
        );
        Rig {
            app,
            viewer_in,
            viewer_out: io::BufReader::new(viewer_out),
            bridge,
            _ends: (input_reader, output_writer),
        }
    }

    fn app_line(app: &Connection) -> String {
        let mut line = String::new();
        io::BufReader::new(app).read_line(&mut line).unwrap();
        line
    }

    #[test]
    fn the_request_goes_first_and_frames_then_pass_both_ways_unmodified() {
        let Rig {
            app,
            mut viewer_in,
            mut viewer_out,
            bridge,
            _ends,
        } = rig();
        let app_side = thread::spawn(move || {
            let request = app_line(&app);
            // the first frame rides right behind the reply in one write
            client::send_all(&app, b"{\"ok\":true,\"result\":{\"id\":\"S\"}}\n{\"kind\":\"hello\"}\n").unwrap();
            let from_viewer = app_line(&app);
            (request, from_viewer)
        });
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || bridge.pump());
        let mut frame = String::new();
        viewer_out.read_line(&mut frame).unwrap();
        assert_eq!(frame, "{\"kind\":\"hello\"}\n");
        viewer_in.write_all(b"{\"kind\":\"ack\"}\n").unwrap();
        let (request, from_viewer) = app_side.join().unwrap();
        let sent: Request = serde_json::from_str(request.trim_end()).unwrap();
        assert_eq!(sent, present());
        assert_eq!(from_viewer, "{\"kind\":\"ack\"}\n");
        // the app hanging up ends the bridge even though stdin stays open
        pumping.join().unwrap();
        drop(viewer_in);
    }

    /// Makes `pipe` hold 64 KiB, which is not the default where pages are larger than 4 KiB.
    #[cfg(target_os = "linux")]
    fn hold_64_kib(pipe: &io::PipeWriter) {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the descriptor is the pipe's, borrowed for the call, which takes an integer.
        let size = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, 64 * 1024) };
        assert_eq!(size, 64 * 1024, "{}", io::Error::last_os_error());
    }

    /// The app ends the stream while the viewer still writes: the bridge is held in a write to a full output, with the
    /// app's last frame unread in the socket, when the app refuses the viewer's frame.
    #[test]
    fn a_frame_the_closed_app_refuses_does_not_lose_the_apps_last_frame() {
        const LAST: &[u8] = b"{\"kind\":\"ended\"}\n";
        let Rig {
            app,
            mut viewer_in,
            mut viewer_out,
            bridge,
            _ends: ends,
        } = rig();
        #[cfg(target_os = "linux")]
        hold_64_kib(&ends.1);
        let (closed, app_closed) = mpsc::channel();
        let app_side = thread::spawn(move || {
            app_line(&app);
            client::send_all(&app, b"{\"ok\":true}\n").unwrap();
            client::send_all(&app, &vec![b'x'; 256 * 1024]).unwrap();
            client::send_all(&app, LAST).unwrap();
            drop(app);
            closed.send(()).unwrap();
        });
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || {
            bridge.pump();
            drop((bridge, ends));
        });
        let mut seen = Vec::new();
        while app_closed.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
            let mut chunk = [0_u8; 4096];
            let count = viewer_out.get_mut().read(&mut chunk).unwrap();
            assert!(count > 0, "the bridge ended before the app closed the stream");
            seen.extend_from_slice(&chunk[..count]);
        }
        viewer_in.write_all(b"{\"kind\":\"ping\"}\n").unwrap();
        // the refusal shows nowhere outside the bridge
        thread::sleep(Duration::from_millis(200));
        viewer_out.read_to_end(&mut seen).unwrap();
        assert!(
            seen.ends_with(LAST),
            "the last frame was lost after {} bytes",
            seen.len()
        );
        pumping.join().unwrap();
        app_side.join().unwrap();
        drop(viewer_in);
    }

    #[test]
    fn stdin_closing_ends_the_bridge_and_the_app_sees_end_of_stream() {
        let Rig {
            app,
            viewer_in,
            viewer_out: _viewer_out,
            bridge,
            _ends,
        } = rig();
        // before anything can shut the bridge's side down: macOS refuses a socket option once the peer shut down
        app.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || bridge.pump());
        drop(viewer_in);
        let mut rest = Vec::new();
        (&app).read_to_end(&mut rest).unwrap();
        assert!(
            String::from_utf8_lossy(&rest).contains("live.present"),
            "the request, then end of stream"
        );
        drop(app);
        pumping.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_viewer_leaving_first_ends_the_bridge() {
        // which side of the bridge notices the end first is up to the scheduler
        for _ in 0..50 {
            let Rig {
                app,
                viewer_in,
                viewer_out: _viewer_out,
                bridge,
                _ends,
            } = rig();
            client::send_all(&app, b"{\"ok\":true}\n").unwrap();
            bridge.open(&present()).unwrap();
            drop(viewer_in);
            bridge.pump();
        }
    }

    /// A socket that fails to read ends the bridge as the app hanging up does, though the app and the viewer are
    /// both still there: the input's read is cancelled, and nothing reaches the output.
    #[cfg(windows)]
    #[test]
    fn a_socket_that_fails_to_read_ends_the_bridge() {
        let Rig {
            app,
            viewer_in,
            viewer_out,
            bridge,
            _ends: ends,
        } = rig();
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        // the app stays silent, so the bridge's next read times out
        bridge
            .socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let pumping = thread::spawn(move || bridge.pump());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !pumping.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the bridge outlived its socket");
            thread::sleep(Duration::from_millis(10));
        }
        pumping.join().unwrap();
        drop(ends);
        let mut written = Vec::new();
        viewer_out.into_inner().read_to_end(&mut written).unwrap();
        assert!(written.is_empty(), "{written:?}");
        drop((app, viewer_in));
    }

    /// A reader that no cancel ends is left to the process's exit once the drain has passed, and the stop says so;
    /// one that sees the stop ends, and the stop says that too.
    #[cfg(windows)]
    #[test]
    fn a_reader_that_will_not_stop_is_given_up_after_the_drain() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        // in no read a cancel could end; only the test can release it
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let stuck = thread::spawn(move || {
            let _ = wait.recv();
        });
        let stopping = std::time::Instant::now();
        let stopped = windows::stop_reader(&stuck, &stop);
        let elapsed = stopping.elapsed();
        // release and join even if an assertion fails
        drop(release);
        stuck.join().unwrap();
        assert!(!stopped);
        assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
        assert!(stop.load(Ordering::SeqCst));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&stop);
        let watching = thread::spawn(move || {
            while !seen.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        assert!(windows::stop_reader(&watching, &stop));
        assert!(watching.is_finished());
        watching.join().unwrap();
    }

    /// A pipe whose writer stays open cannot finish its read until the stop cancels it. The read starts even if
    /// the stop flag is already set, so a cancel that lands before the read must be retried.
    #[cfg(windows)]
    #[test]
    fn a_blocked_pipe_reader_is_cancelled_and_can_be_joined() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED;
        let (mut input, writer) = io::pipe().unwrap();
        let (ready, waiting) = std::sync::mpsc::sync_channel(0);
        let (sent, result) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            ready.send(()).unwrap();
            sent.send(input.read(&mut [0_u8; 1])).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        let stop = AtomicBool::new(false);
        let stopped = windows::stop_reader(&reader, &stop);
        // unblock a reader the stop failed to cancel, then join before asserting
        drop(writer);
        reader.join().unwrap();
        assert!(stopped, "the blocked read was abandoned");
        assert!(stop.load(Ordering::SeqCst));
        assert_eq!(
            result.recv().unwrap().unwrap_err().raw_os_error(),
            Some(i32::try_from(ERROR_OPERATION_ABORTED).unwrap())
        );
    }

    /// Set in the environment of [`the_console_probe`]'s process.
    #[cfg(windows)]
    const CONSOLE_PROBE: &str = "NGTERMCTL_TEST_STREAM_CONSOLE_PROBE";

    /// A console on both ends of the bridge: while it pumps, the input is raw VT (a key reaches the app at once, with
    /// no Enter and no echo) and the output takes VT; a frame lands on the screen as it was sent; and once the app
    /// hangs up, both are put back as they were. In a copy of this binary in a console of its own, since the tests'
    /// stdio is piped and the console is the process's.
    #[cfg(windows)]
    #[test]
    fn a_console_on_both_ends_is_put_in_vt_mode_while_the_bridge_pumps() {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "stream_bridge::tests::the_console_probe",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CONSOLE_PROBE, "1")
            .creation_flags(CREATE_NEW_CONSOLE)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{printed}");
        assert!(printed.contains("the console probe ran"), "{printed}");
    }

    /// A console handle of this process's console: `CONIN$` or `CONOUT$`.
    #[cfg(windows)]
    fn console(name: &str) -> File {
        std::fs::OpenOptions::new().read(true).write(true).open(name).unwrap()
    }

    #[cfg(windows)]
    fn console_mode(console: &File) -> u32 {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::Console::GetConsoleMode;
        let mut mode = 0;
        // SAFETY: the handle is an open console handle, `mode` a writable `u32`.
        assert_ne!(unsafe { GetConsoleMode(console.as_raw_handle(), &raw mut mode) }, 0);
        mode
    }

    /// Waits up to ten seconds for `ready`.
    #[cfg(windows)]
    fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Types `key` into the console's input, as a key press.
    #[cfg(windows)]
    fn type_key(input: &File, key: u8) {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::Console::{INPUT_RECORD, KEY_EVENT, WriteConsoleInputW};
        let mut record = INPUT_RECORD {
            EventType: u16::try_from(KEY_EVENT).unwrap(),
            ..INPUT_RECORD::default()
        };
        record.Event.KeyEvent.bKeyDown = 1;
        record.Event.KeyEvent.wRepeatCount = 1;
        record.Event.KeyEvent.wVirtualKeyCode = u16::from(key.to_ascii_uppercase());
        record.Event.KeyEvent.uChar.UnicodeChar = u16::from(key);
        let mut written = 0;
        // SAFETY: the handle is the console's input, `record` one live record and `written` a writable `u32`.
        let ok = unsafe { WriteConsoleInputW(input.as_raw_handle(), &raw const record, 1, &raw mut written) };
        assert_ne!(ok, 0);
        assert_eq!(written, 1);
    }

    /// The text of the console screen's first row.
    #[cfg(windows)]
    fn first_row(output: &File) -> String {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::Console::{COORD, ReadConsoleOutputCharacterW};
        let mut row = [0_u16; 64];
        let mut read = 0;
        // SAFETY: the handle is the console's screen, `row` holds the `u16`s asked for and `read` is writable.
        let ok = unsafe {
            ReadConsoleOutputCharacterW(
                output.as_raw_handle(),
                row.as_mut_ptr(),
                u32::try_from(row.len()).unwrap(),
                COORD { X: 0, Y: 0 },
                &raw mut read,
            )
        };
        assert_ne!(ok, 0);
        String::from_utf16_lossy(&row[..usize::try_from(read).unwrap()])
    }

    /// Not a test of its own: [`a_console_on_both_ends_is_put_in_vt_mode_while_the_bridge_pumps`] in the console of
    /// its own it runs in; without [`CONSOLE_PROBE`], nothing.
    #[cfg(windows)]
    #[test]
    fn the_console_probe() {
        use windows_sys::Win32::System::Console::{
            DISABLE_NEWLINE_AUTO_RETURN, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        };
        if std::env::var_os(CONSOLE_PROBE).is_none() {
            return;
        }
        let (input, output) = (console("CONIN$"), console("CONOUT$"));
        let (input_was, output_was) = (console_mode(&input), console_mode(&output));
        let (app, bridge_side) = ngterm_server::endpoint::pair().unwrap();
        let bridge = StreamBridge::new(bridge_side, input.try_clone().unwrap(), output.try_clone().unwrap());
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || bridge.pump());

        let cooked = ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT;
        let vt = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN;
        wait_until("raw VT input and VT output", || {
            let mode = console_mode(&input);
            mode & ENABLE_VIRTUAL_TERMINAL_INPUT != 0 && mode & cooked == 0 && console_mode(&output) & vt == vt
        });
        app.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // past the request
        client::read_socket_line(&app, MAX_REQUEST_LINE_BYTES).unwrap();
        type_key(&input, b'x');
        let mut key = [0_u8; 1];
        (&app).read_exact(&mut key).unwrap();
        assert_eq!(&key, b"x");
        client::send_all(&app, b"{\"kind\":\"hello\"}\n").unwrap();
        wait_until("the frame on the screen", || {
            first_row(&output).starts_with("{\"kind\":\"hello\"}")
        });

        app.shutdown(Shutdown::Both).unwrap();
        wait_until("the bridge's end", || pumping.is_finished());
        pumping.join().unwrap();
        assert_eq!(console_mode(&input), input_was);
        assert_eq!(console_mode(&output), output_was);
        println!("the console probe ran");
    }

    #[cfg(unix)]
    #[test]
    fn the_viewer_leaving_first_ends_the_bridge_without_sigpipe() {
        // with SIGPIPE at its default, as the real binary runs: the socket side ending after the input did wakes the
        // finished input side's cancel pipe, which must still have its reader. Repeated, as which side of the bridge
        // notices the end first is up to the scheduler.
        crate::local::default_sigpipe::run(
            "stream_bridge::tests::the_viewer_leaving_first_ends_the_bridge_without_sigpipe",
            || {
                for _ in 0..200 {
                    let Rig {
                        app,
                        viewer_in,
                        viewer_out: _viewer_out,
                        bridge,
                        _ends,
                    } = rig();
                    client::send_all(&app, b"{\"ok\":true}\n").unwrap();
                    bridge.open(&present()).unwrap();
                    drop(viewer_in);
                    bridge.pump();
                }
            },
        );
    }

    #[test]
    fn a_refusal_or_a_silent_close_is_an_error_and_writes_nothing() {
        let Rig {
            app,
            viewer_out,
            bridge,
            _ends: ends,
            ..
        } = rig();
        client::send_all(&app, b"{\"ok\":false,\"error\":\"no such session: S\"}\n").unwrap();
        assert_eq!(bridge.open(&present()), Err("no such session: S".to_owned()));
        drop(bridge);
        drop(ends);
        let mut written = Vec::new();
        viewer_out.into_inner().read_to_end(&mut written).unwrap();
        assert!(written.is_empty());
        let Rig { app, bridge, .. } = rig();
        // takes the request, then hangs up without answering
        let hanging_up = thread::spawn(move || drop(app_line(&app)));
        assert_eq!(
            bridge.open(&present()),
            Err("the app closed the connection without answering".to_owned())
        );
        hanging_up.join().unwrap();
    }

    #[test]
    fn a_reply_that_refuses_without_a_reason_or_does_not_decode_is_an_error() {
        let Rig { app, bridge, .. } = rig();
        client::send_all(&app, b"{\"ok\":false}\n").unwrap();
        assert_eq!(bridge.open(&present()), Err("the app refused the stream".to_owned()));
        let Rig { app, bridge, .. } = rig();
        client::send_all(&app, b"not json\n").unwrap();
        let error = bridge.open(&present()).unwrap_err();
        assert!(error.starts_with("could not decode the reply: "), "{error}");
    }

    /// A request that cannot go out is an error. The bridge's own side is shut for writing rather than the app's end
    /// dropped: a sibling test's child can hold that end between its fork and its exec, and take the request.
    #[cfg(unix)]
    #[test]
    fn a_request_that_cannot_be_sent_is_an_error() {
        // macOS needs the peer to stay connected until the shutdown.
        let Rig { app: _app, bridge, .. } = rig();
        bridge.socket.shutdown(Shutdown::Write).unwrap();
        assert_eq!(bridge.open(&present()), Err("could not send the request".to_owned()));
    }

    /// A request that cannot go out is an error. A pipe has no half-close, so the bridge's own side is shut down
    /// whole, with the app's end still there.
    #[cfg(windows)]
    #[test]
    fn a_request_that_cannot_be_sent_is_an_error() {
        let Rig { app: _app, bridge, .. } = rig();
        bridge.socket.shutdown(Shutdown::Both).unwrap();
        assert_eq!(bridge.open(&present()), Err("could not send the request".to_owned()));
    }

    /// The viewer no longer reading the output ends the bridge at the next frame, though its input stays open.
    #[cfg(unix)]
    #[test]
    fn the_output_closing_ends_the_bridge() {
        let Rig {
            app,
            viewer_in,
            viewer_out,
            bridge,
            _ends,
        } = rig();
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        // before the bridge can end: macOS refuses a socket option once the peer has gone
        app.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        drop(viewer_out);
        let pumping = thread::spawn(move || bridge.pump());
        // a sibling test's child holds the pipe's read end between its fork and its exec, so a frame can still land
        // there; the first one after finds no reader
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !pumping.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the bridge outlived its output");
            let _ = client::send_all(&app, b"{\"kind\":\"frame\"}\n");
            thread::yield_now();
        }
        pumping.join().unwrap();
        drop(viewer_in);
    }

    /// An input that fails to read ends the bridge as its end does: the app sees the request, then end of stream.
    #[cfg(unix)]
    #[test]
    fn an_input_that_fails_to_read_ends_the_bridge_and_the_app_sees_end_of_stream() {
        let (app, bridge_side) = ngterm_server::endpoint::pair().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (_viewer_out, output) = io::pipe().unwrap();
        let bridge = StreamBridge::new(bridge_side, File::open(directory.path()).unwrap(), file(output));
        app.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || bridge.pump());
        let mut rest = Vec::new();
        (&app).read_to_end(&mut rest).unwrap();
        assert!(
            String::from_utf8_lossy(&rest).contains("live.present"),
            "the request, then end of stream"
        );
        drop(app);
        pumping.join().unwrap();
    }

    /// A process out of descriptors cannot duplicate its stdin and stdout for the bridge, and says so with the OS's
    /// reason. In a copy of the binary of its own, since the descriptor limit is process-wide.
    #[cfg(unix)]
    #[test]
    fn a_bridge_over_stdio_without_spare_descriptors_says_why() {
        crate::local::default_sigpipe::run(
            "stream_bridge::tests::a_bridge_over_stdio_without_spare_descriptors_says_why",
            || {
                let (_app, bridge_side) = ngterm_server::endpoint::pair().unwrap();
                // SAFETY: a zeroed `rlimit` is overwritten by `getrlimit`.
                let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
                // SAFETY: `limit` is a valid, writable `rlimit`.
                assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) }, 0);
                let lowered = libc::rlimit {
                    rlim_cur: 3,
                    rlim_max: limit.rlim_max,
                };
                // SAFETY: `lowered` is a valid `rlimit`; only the soft limit drops, so it can be put back.
                assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const lowered) }, 0);
                let bridge = StreamBridge::over_stdio(bridge_side);
                // SAFETY: `limit` is the limit `getrlimit` read above.
                assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) }, 0);
                let error = bridge.unwrap_err();
                assert!(error.starts_with("no stdin or stdout: "), "{error}");
                assert!(!error.contains("os error"), "{error}");
            },
        );
    }

    #[test]
    fn the_input_ending_while_the_app_is_silent_ends_the_bridge() {
        let Rig {
            app,
            viewer_in,
            viewer_out: _viewer_out,
            bridge,
            _ends,
        } = rig();
        client::send_all(&app, b"{\"ok\":true}\n").unwrap();
        bridge.open(&present()).unwrap();
        let pumping = thread::spawn(move || bridge.pump());
        thread::sleep(Duration::from_millis(100));
        drop(viewer_in);
        pumping.join().unwrap();
        drop(app);
    }
}
