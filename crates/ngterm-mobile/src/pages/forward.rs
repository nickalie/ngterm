//! The way to a page that a machine serves on its own loopback: a listener on the phone's loopback (`127.0.0.1`, and
//! `[::1]` too for a name under `localhost`) whose connections go to that one address and port of the machine, each on
//! its own ssh channel, for as long as the page is shown.
//!
//! Every app on the phone can connect to the phone's loopback, and so can another page. The listener therefore takes a
//! connection only when its first request carries the page's own secret, a cookie the app puts into the page's store
//! before the first load. Any other connection gets `403` and reaches nothing: no channel opens for it. After that
//! first request the bytes pass as they are. The cookie has no `SameSite` limit, so a page that comes back from
//! another site still loads. A cookie holds for every port of its host, so the page's content rules (`setup`) block the
//! other ports, where another app could listen for it. A page on `https` is refused, as its requests cannot be read
//! here.

use std::cell::Cell;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::rc::Rc;
use std::time::Duration;

use ngterm_core::remote::page_tunnel::{TunnelPlan, forward_port_for};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::records::PageCookie;
use crate::transport::{Channel, ChannelOutput, Connection};

/// The name of the cookie that carries the secret.
pub(crate) const COOKIE: &str = "ngterm-page";
/// The longest head of a first request.
const MAX_HEAD: usize = 64 * 1024;
/// How long a connection may take to send that head.
const HEAD_LIMIT: Duration = Duration::from_secs(10);
/// The connections one page may hold. A browser takes six for each host, and its web sockets come on top.
const MAX_CONNECTIONS: usize = 64;
const CHUNK: usize = 32 * 1024;

const REFUSED: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 42\r\nConnection: close\r\n\r\nThis address opens only in ngterm's page.\n";

pub(crate) const HTTPS: &str = "a phone cannot show an https page on the machine's own loopback";
const NO_PORT: &str = "the phone has no free port for the page";

/// A page's listener. Dropping it closes the port and every connection through it.
pub(crate) struct Forward {
    pub(crate) plan: TunnelPlan,
    secret: String,
    task: AbortHandle,
    tasks: Rc<Tasks>,
}

/// The connections' tasks, stopped with the forward.
#[derive(Debug, Default)]
struct Tasks {
    running: std::cell::RefCell<Vec<AbortHandle>>,
    open: Cell<usize>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
        for task in self.tasks.running.borrow_mut().drain(..) {
            task.abort();
        }
    }
}

impl std::fmt::Debug for Forward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forward").finish_non_exhaustive()
    }
}

impl Forward {
    /// The cookie the page's web view must send.
    pub(crate) fn cookie(&self) -> PageCookie {
        PageCookie {
            host: self.plan.local_url.host_str().unwrap_or_default().to_owned(),
            name: COOKIE.to_owned(),
            value: self.secret.clone(),
        }
    }
}

/// The host and port of loopback page `address` as ssh's `direct-tcpip` names them.
///
/// # Errors
///
/// Why the phone cannot show the page.
pub(crate) fn target(address: &str) -> Result<(String, u16), String> {
    let plan = TunnelPlan::new(address, 1).ok_or_else(|| "the page's address is not valid".to_owned())?;
    if plan.local_url.scheme() != "http" {
        return Err(HTTPS.to_owned());
    }
    let host = plan.target_host.trim_matches(['[', ']']).to_owned();
    Ok((host, plan.target_port))
}

/// Opens the forward of loopback page `address`, whose connections go through `connection`.
///
/// # Errors
///
/// Why the phone cannot show the page.
pub(crate) async fn open<C: Connection>(connection: Rc<C>, address: &str) -> Result<Forward, String> {
    let (host, port) = target(address)?;
    let no_port = |_| NO_PORT.to_owned();
    // the port of each other page is bound, so none is given here
    let local = forward_port_for(address, port, []).map_err(no_port)?;
    let plan = TunnelPlan::new(address, local).ok_or_else(|| "the page's address is not valid".to_owned())?;
    let mut listeners = vec![
        TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, local)))
            .await
            .map_err(no_port)?,
    ];
    if plan.bind_host == "localhost" {
        // no IPv6 on the phone means nothing can load the page from there
        listeners.extend(
            TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, local)))
                .await
                .ok(),
        );
    }
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let tasks = Rc::new(Tasks::default());
    let serving = serve(listeners, connection, (host, port), secret.clone(), Rc::clone(&tasks));
    let task = tokio::task::spawn_local(serving).abort_handle();
    Ok(Forward {
        plan,
        secret,
        task,
        tasks,
    })
}

async fn accept(listeners: &[TcpListener]) -> io::Result<TcpStream> {
    let [first, rest @ ..] = listeners else {
        return std::future::pending().await;
    };
    match rest {
        [] => first.accept().await,
        [second, ..] => tokio::select! {
            taken = first.accept() => taken,
            taken = second.accept() => taken,
        },
    }
    .map(|(stream, _)| stream)
}

async fn serve<C: Connection>(
    listeners: Vec<TcpListener>,
    connection: Rc<C>,
    target: (String, u16),
    secret: String,
    tasks: Rc<Tasks>,
) {
    loop {
        let Ok(stream) = accept(&listeners).await else {
            // out of descriptors for now
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        if tasks.open.get() >= MAX_CONNECTIONS {
            continue;
        }
        tasks.open.set(tasks.open.get() + 1);
        let held = Held(Rc::clone(&tasks));
        let (connection, target, secret) = (Rc::clone(&connection), target.clone(), secret.clone());
        let task = tokio::task::spawn_local(async move {
            let _held = held;
            carry(stream, &*connection, &target, &secret).await;
        });
        let mut running = tasks.running.borrow_mut();
        running.retain(|task| !task.is_finished());
        running.push(task.abort_handle());
    }
}

struct Held(Rc<Tasks>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.open.set(self.0.open.get() - 1);
    }
}

/// One connection, from its first request to its end.
async fn carry<C: Connection>(mut stream: TcpStream, connection: &C, (host, port): &(String, u16), secret: &str) {
    let Ok(Some(first)) = tokio::time::timeout(HEAD_LIMIT, head(&mut stream)).await else {
        return;
    };
    if !carries(&first, secret) {
        let _ = stream.write_all(REFUSED).await;
        let _ = stream.shutdown().await;
        return;
    }
    let Ok(channel) = connection.forward(host, *port).await else {
        return;
    };
    if channel.writer.write(&first) {
        join(stream, channel).await;
    }
}

/// The first bytes of a connection up to the end of its first request's head, and what came with them; `None` when
/// the head is too long or never ends.
async fn head(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut read = Vec::new();
    loop {
        let from = read.len().saturating_sub(3);
        if stream.read_buf(&mut read).await.ok()? == 0 {
            return None;
        }
        if read[from..].windows(4).any(|end| end == b"\r\n\r\n") {
            return Some(read);
        }
        if read.len() > MAX_HEAD {
            return None;
        }
    }
}

/// Whether the first request's head in `read` has the page's cookie.
fn carries(read: &[u8], secret: &str) -> bool {
    let end = read.windows(4).position(|end| end == b"\r\n\r\n").unwrap_or(0);
    let head = String::from_utf8_lossy(&read[..end]);
    head.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        .flat_map(|(_, cookies)| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .any(|(name, value)| name == COOKIE && same(value.as_bytes(), secret.as_bytes()))
}

/// Compares in a time that tells nothing about where two secrets differ.
fn same(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
}

/// Passes the bytes of `stream` and `channel` to each other until the machine's side ends.
async fn join(stream: TcpStream, mut channel: Channel) {
    let (mut from_page, mut to_page) = stream.into_split();
    let writer = channel.writer.clone();
    let up = async move {
        let mut buffer = vec![0; CHUNK];
        loop {
            match from_page.read(&mut buffer).await {
                Ok(read) if read > 0 => {
                    if !writer.write(&buffer[..read]) {
                        return;
                    }
                    // a machine that takes nothing must not make the phone hold an upload
                    writer.flushed().await;
                }
                _ => {
                    let _ = writer.eof();
                    return std::future::pending().await;
                }
            }
        }
    };
    let down = async {
        loop {
            match channel.reader.read().await {
                ChannelOutput::Data(bytes) => {
                    if to_page.write_all(&bytes).await.is_err() {
                        return;
                    }
                }
                ChannelOutput::Stderr(_) => {}
                ChannelOutput::End(_) => {
                    let _ = to_page.shutdown().await;
                    return;
                }
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
    }
    let _ = channel.writer.close();
}

#[cfg(test)]
mod tests;
