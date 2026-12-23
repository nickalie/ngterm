//! A loopback URL page carried to the machine presenting its session, an extension beyond upstream, which refuses such a
//! page (`OverlayHtmlError.remoteLoopback`): a page an origin opens at `http://127.0.0.1:PORT/` names a server on the
//! origin, so the presenter forwards a port of its own loopback to it over ssh and loads the page there.
//!
//! - The origin hands such a page over only to a presenter whose hello lists [`TUNNEL_KIND`]; any other keeps
//!   upstream's refusal.
//! - The presenter starts the forward as a page helper ([`super::replica_page::PageHelperLauncher`]): an ssh with
//!   `-L` whose remote command prints [`READY_LINE`] and then waits on its stdin. ssh binds the forward before the
//!   session runs that command, so the line arriving means the local port listens; the page is placed only then, so
//!   it never loads before the forward is up. Nothing checks the origin's server. Stopping the helper closes its
//!   stdin, which ends the forward.
//! - The page's address on the presenter is the forwarded one ([`TunnelPlan::local_url`]); what the origin reads back
//!   names its own address again ([`TunnelPlan::origin_address`]).
//! - The forward listens on the origin's own port when this machine has it free and no other forward holds it
//!   ([`forward_port`]), so the page sends a `Host` the origin's server takes for its own: a server guarding against
//!   DNS rebinding answers only `127.0.0.1:PORT` or `localhost:PORT`. Only a port taken here falls back to another
//!   one. The page loads at 127.0.0.1 even when the origin named `localhost`: the forward listens on IPv4 alone, and
//!   `localhost` here may reach a server of this machine's own on `[::1]`.
//! - A page at a name under `localhost` (`app.localhost`) keeps that name, since the origin's server can choose the page
//!   by it (upstream's `ForwardedPage`). Both ends of its forward use `localhost`, which ssh always resolves, so the
//!   forward listens on `[::1]` too, and its port is one that no server of this machine's holds on either family
//!   ([`forward_port_for`]). An older viewer does not know these names and would load its own server, so the origin
//!   hands such a page only to a viewer whose hello lists [`TUNNEL_NAMES_KIND`].
//! - The page loads in a browser store of its own, never the saved one: that store keys cookies by host alone, and
//!   forwarded pages of different origins share a host. The origin's commands that arrive before the page is placed
//!   apply once it is.
//! - ssh's connection sharing is off for the forward, which would otherwise belong to a shared master and outlive the
//!   page.
//! - The forward ending ends the page, as a file page's helper ending does.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};

use socket2::{Domain, Protocol, Socket, Type};
use url::Url;

/// The capability a viewer's hello lists when it carries an origin's loopback pages over ssh. It names no frame body.
pub const TUNNEL_KIND: &str = "page.tunnel";

/// The capability a viewer's hello lists when it also carries an origin's pages at names under `localhost`. It names no
/// frame body.
pub const TUNNEL_NAMES_KIND: &str = "page.tunnel.names";

/// What the forward's remote command prints once the forward is up.
pub const READY_LINE: &str = "ngterm-tunnel-ready";

/// A loopback page's forward: where it reaches on the origin and where the presenter loads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelPlan {
    /// The host the origin serves the page on, as ssh's `-L` takes it (an IPv6 address in brackets).
    pub target_host: String,
    pub target_port: u16,
    /// The host the forward listens on here, as ssh's `-L` takes it.
    pub bind_host: &'static str,
    /// The port of this machine's loopback the forward listens on.
    pub local_port: u16,
    /// The page's address on this machine.
    pub local_url: Url,
    /// The page's origin on the other machine, `scheme://host[:port]`.
    origin_base: String,
    /// The same on this machine.
    local_base: String,
}

impl TunnelPlan {
    /// The forward of `address`, a loopback URL on the origin, to `local_port` on this machine; `None` for an address
    /// that is no loopback web URL.
    #[must_use]
    pub fn new(address: &str, local_port: u16) -> Option<Self> {
        if !crate::html::names_loopback(address) {
            return None;
        }
        let named = crate::html::is_localhost_name(address);
        let origin = Url::parse(address).ok()?;
        let target_host = forward_host(&origin)?;
        let target_port = origin.port_or_known_default()?;
        let mut local_url = origin.clone();
        if !named {
            local_url.set_host(Some("127.0.0.1")).ok()?;
        }
        local_url.set_port(Some(local_port)).ok()?;
        Some(Self {
            target_host,
            target_port,
            bind_host: if named { "localhost" } else { "127.0.0.1" },
            local_port,
            origin_base: origin.origin().ascii_serialization(),
            local_base: local_url.origin().ascii_serialization(),
            local_url,
        })
    }

    /// `address`, one this machine's page shows, as the origin names it: the forwarded origin becomes the origin's own
    /// again, any other address stays as it is.
    #[must_use]
    pub fn origin_address(&self, address: &str) -> String {
        match address.strip_prefix(&self.local_base) {
            Some(rest) if rest.is_empty() || rest.starts_with(['/', '?', '#']) => format!("{}{rest}", self.origin_base),
            _ => address.to_owned(),
        }
    }
}

/// The host on the origin that a forward of loopback page `url` reaches: its own, or `localhost` for a name under it,
/// which ssh may not resolve.
pub(super) fn forward_host(url: &Url) -> Option<String> {
    if crate::html::is_localhost_name(url.as_str()) {
        return Some("localhost".to_owned());
    }
    url.host_str().map(str::to_owned)
}

/// [`forward_port`] for loopback page `address`: one at a name under `localhost`, which the web view can also load from
/// `[::1]`, takes only a port that no server of this machine's holds there either.
///
/// # Errors
///
/// No port could be bound.
pub fn forward_port_for(address: &str, target_port: u16, held: impl IntoIterator<Item = u16>) -> std::io::Result<u16> {
    if !crate::html::is_localhost_name(address) {
        return forward_port(target_port, held);
    }
    let mut taken: Vec<u16> = held.into_iter().collect();
    loop {
        let port = forward_port(target_port, taken.iter().copied())?;
        if v6_port_free(port) {
            return Ok(port);
        }
        taken.push(port);
    }
}

/// The port of this machine's loopback a forward to the origin's `target_port` listens on: that same port when no
/// server of this machine's holds it ([`port_free`]) and no forward of `held` (this machine's other forwards, some of
/// them not bound by ssh yet) has it, so the page's `Host` names the origin's own port; else a free one no forward of
/// `held` has. Another program may take it before ssh binds it; the forward then fails and the page is refused.
///
/// # Errors
///
/// No port could be bound.
pub fn forward_port(target_port: u16, held: impl IntoIterator<Item = u16>) -> std::io::Result<u16> {
    forward_port_from(target_port, held, || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
}

/// [`forward_port`], its fallback taking the port of a listener `ephemeral` binds.
fn forward_port_from(
    target_port: u16,
    held: impl IntoIterator<Item = u16>,
    mut ephemeral: impl FnMut() -> std::io::Result<TcpListener>,
) -> std::io::Result<u16> {
    let held: Vec<u16> = held.into_iter().collect();
    if target_port != 0 && !held.contains(&target_port) && port_free(target_port) {
        return Ok(target_port);
    }
    // A held port no ssh has bound yet is free to the OS; keeping it bound here makes the next bind get another one.
    let mut skipped = Vec::new();
    loop {
        let listener = ephemeral()?;
        let port = listener.local_addr()?.port();
        if !held.contains(&port) {
            return Ok(port);
        }
        skipped.push(listener);
    }
}

/// A port free on this machine that no other test takes, in this process or another: below every OS's default
/// ephemeral range (Linux 32768, macOS and Windows 49152), so no bind to port 0 or outgoing connection is handed it,
/// and claimed through [`claim_test_port`], so a parallel test process of another checkout never takes it too. A port
/// freed from a bind to port 0 may go to a parallel test's socket before the test reuses it. Each process starts at
/// an offset of its own, so parallel test processes seldom try the same claims.
#[cfg(test)]
pub(crate) fn reserved_test_port() -> u16 {
    use std::sync::{
        LazyLock,
        atomic::{AtomicU16, Ordering},
    };
    const RANGE: std::ops::Range<u16> = 31_000..32_768;
    const SPAN: u16 = RANGE.end - RANGE.start;
    static NEXT: LazyLock<AtomicU16> =
        LazyLock::new(|| AtomicU16::new(u16::try_from(std::process::id() % u32::from(SPAN)).expect("below the span")));
    (0..SPAN)
        .map(|_| RANGE.start + NEXT.fetch_add(1, Ordering::Relaxed) % SPAN)
        .find(|&port| claim_test_port(port) && port_free(port))
        .expect("a free port below the ephemeral ranges")
}

/// Whether this process holds the claim on `port`, taking it when no other process holds it: an exclusive lock on a
/// file of the user's temp dir, kept for the process's life and released by the OS when it exits, however it ends.
#[cfg(test)]
fn claim_test_port(port: u16) -> bool {
    use std::{
        collections::HashMap,
        fs::{File, TryLockError},
        sync::{LazyLock, Mutex},
    };
    static CLAIMS: LazyLock<Mutex<HashMap<u16, File>>> = LazyLock::new(Mutex::default);
    let mut claims = CLAIMS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if claims.contains_key(&port) {
        return true;
    }
    let file = test_port_claim_file(port);
    match file.try_lock() {
        Ok(()) => {
            claims.insert(port, file);
            true
        }
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(error)) => panic!("claiming test port {port}: {error}"),
    }
}

/// The file whose exclusive lock claims test `port` for one process of this user's.
#[cfg(test)]
fn test_port_claim_file(port: u16) -> std::fs::File {
    let dir = std::env::temp_dir().join("ngterm-core-test-ports");
    std::fs::create_dir_all(&dir).expect("the test port claims' directory");
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{port}.lock")))
        .expect("a test port's claim file")
}

/// Whether no server of this machine's listens on `port` where a connection to 127.0.0.1 would reach it. Binding
/// 127.0.0.1 alone does not tell: macOS lets it sit beside a wildcard listener under the `SO_REUSEADDR` std and ssh
/// set, and Windows beside one even without, so ssh would bind it too and take that server's loopback traffic. A bind
/// of the wildcard itself collides with such a listener: `0.0.0.0` everywhere, which on Linux and macOS a dual-stack
/// `[::]` server holds too, and on Windows `[::]` in dual mode ([`dual_stack_free`]). A server holding `[::]` alone
/// (`IPV6_V6ONLY`, Windows' default) never answers 127.0.0.1 and leaves the port free. The probes bind and never
/// listen, so no firewall asks about a wildcard listener.
fn port_free(port: u16) -> bool {
    let v4 = [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED]
        .into_iter()
        .all(|address| bind_alone(SocketAddr::from((address, port)), false).is_ok());
    v4 && dual_stack_free(port)
}

/// Whether no server of this machine's listens on `port` where a connection to `[::1]` would reach it. The probes are
/// IPv6-only, so an IPv4 server does not count. A machine without IPv6 has no such server.
fn v6_port_free(port: u16) -> bool {
    [Ipv6Addr::LOCALHOST, Ipv6Addr::UNSPECIFIED]
        .into_iter()
        .all(|address| !port_taken(&bind_alone(SocketAddr::from((address, port)), true)))
}

/// Whether a probe's `bound` says that another socket holds the port.
fn port_taken(bound: &std::io::Result<()>) -> bool {
    bound.as_ref().is_err_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
        )
    })
}

/// Whether no dual-stack server holds `[::]:port` on Windows, which binds `0.0.0.0` beside one: a dual-mode `[::]`
/// collides with it there but binds beside an IPv6-only one. On Linux and macOS that probe collides with an IPv6-only
/// server too, and the `0.0.0.0` one already finds a dual-stack server. A machine without IPv6 has no dual-stack
/// server.
#[cfg(windows)]
fn dual_stack_free(port: u16) -> bool {
    !port_taken(&bind_alone(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)), false))
}

#[cfg(not(windows))]
const fn dual_stack_free(_port: u16) -> bool {
    true
}

/// Binds a TCP socket to `address` without listening, an IPv6 one in dual mode unless `only_v6`, with the
/// `SO_REUSEADDR` std sets on Unix, so a connection a closed forward left in `TIME_WAIT` does not hold its port.
fn bind_alone(address: SocketAddr, only_v6: bool) -> std::io::Result<()> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    if address.is_ipv6() {
        socket.set_only_v6(only_v6)?;
    }
    socket.bind(&address.into())
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use super::*;

    #[test]
    fn a_loopback_page_is_forwarded_to_the_same_path_on_this_machine() {
        let plan = TunnelPlan::new("http://127.0.0.1:47231/board?run=3#top", 50123).unwrap();
        assert_eq!(plan.target_host, "127.0.0.1");
        assert_eq!(plan.target_port, 47231);
        assert_eq!(plan.local_url.as_str(), "http://127.0.0.1:50123/board?run=3#top");
        let plan = TunnelPlan::new("http://localhost/", 50123).unwrap();
        assert_eq!((plan.target_host.as_str(), plan.target_port), ("localhost", 80));
        let plan = TunnelPlan::new("https://[::1]:8443/x", 50123).unwrap();
        assert_eq!((plan.target_host.as_str(), plan.target_port), ("[::1]", 8443));
        assert_eq!(plan.local_url.as_str(), "https://127.0.0.1:50123/x");
    }

    /// Upstream's `ForwardedPageTests.aLoopbackPageKeepsItsHostAndTakesTheLocalPort`, its names under `localhost`.
    #[test]
    fn a_localhost_name_stays_in_the_address_over_a_forward_between_localhosts() {
        for (address, port, local) in [
            (
                "http://App.localhost:3000/a?x=1",
                3000,
                "http://app.localhost:5001/a?x=1",
            ),
            ("https://a.b.localhost/", 443, "https://a.b.localhost:5001/"),
        ] {
            let plan = TunnelPlan::new(address, 5001).unwrap();
            assert_eq!((plan.target_host.as_str(), plan.target_port), ("localhost", port));
            assert_eq!(plan.bind_host, "localhost");
            assert_eq!(plan.local_url.as_str(), local);
        }
        let plan = TunnelPlan::new("http://app.localhost:3000/", 5001).unwrap();
        assert_eq!(
            plan.origin_address("http://app.localhost:5001/runs"),
            "http://app.localhost:3000/runs"
        );
    }

    #[test]
    fn a_named_page_takes_no_port_a_server_holds_on_ipv6() {
        let Some((_only_v6, port)) = ipv6_server(true) else {
            return; // IPv6 is optional on the host.
        };
        let named = format!("http://app.localhost:{port}/");
        let other = forward_port_for(&named, port, []).unwrap();
        assert_ne!(other, port, "the web view can load the name from [::1]");
        assert_ne!(other, 0);
        assert_eq!(
            forward_port_for(&format!("http://localhost:{port}/"), port, []).unwrap(),
            port,
            "a page at 127.0.0.1 never reaches it"
        );
    }

    #[test]
    fn a_named_page_takes_the_origins_port_when_it_is_free_here() {
        let port = reserved_test_port();
        let address = format!("http://app.localhost:{port}/");
        assert_eq!(forward_port_for(&address, port, []).unwrap(), port);
        assert_ne!(forward_port_for(&address, port, [port]).unwrap(), port);
    }

    #[test]
    fn only_a_loopback_web_url_is_forwarded() {
        for address in [
            "http://example.com/",
            "file:///tmp/a.html",
            "http://127.0.0.2/",
            "not a url",
        ] {
            assert_eq!(TunnelPlan::new(address, 50123), None, "{address}");
        }
    }

    #[test]
    fn the_origin_reads_its_own_address_back() {
        let plan = TunnelPlan::new("http://localhost:5173/", 50123).unwrap();
        assert_eq!(
            plan.origin_address("http://127.0.0.1:50123/runs/2?x=1"),
            "http://localhost:5173/runs/2?x=1"
        );
        assert_eq!(plan.origin_address("http://127.0.0.1:50123"), "http://localhost:5173");
        assert_eq!(plan.origin_address("https://example.com/"), "https://example.com/");
        assert_eq!(
            plan.origin_address("http://127.0.0.1:501234/"),
            "http://127.0.0.1:501234/",
            "another port that starts with the same digits is not the forward"
        );
    }

    #[test]
    fn a_forward_takes_the_origins_port_when_it_is_free_here() {
        let busy = reserved_test_port();
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, busy)).unwrap();
        let port = forward_port(busy, []).unwrap();
        assert_ne!(port, 0);
        assert_ne!(port, busy, "a port taken here falls back to another");
        drop(taken);
        assert_eq!(forward_port(busy, []).unwrap(), busy, "a free port is the origin's own");
    }

    #[test]
    fn a_reserved_port_is_claimed_from_every_other_process() {
        let port = reserved_test_port();
        assert!((31_000..32_768).contains(&port));
        assert!(
            matches!(
                test_port_claim_file(port).try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ),
            "another process's claim on the port fails while this one lives"
        );
        assert!(claim_test_port(port), "the claim stays this process's own");
        assert_ne!(reserved_test_port(), port, "never handed out twice in a row");
    }

    /// The fallback through `ephemeral`, with the ports the listeners it bound hold.
    fn fallback(
        target_port: u16,
        held: &[u16],
        mut ephemeral: impl FnMut() -> std::io::Result<TcpListener>,
    ) -> (u16, Vec<u16>) {
        let mut bound = Vec::new();
        let port = forward_port_from(target_port, held.iter().copied(), || {
            let listener = ephemeral()?;
            bound.push(listener.local_addr()?.port());
            Ok(listener)
        })
        .unwrap();
        (port, bound)
    }

    #[test]
    fn a_fallback_takes_the_port_the_os_hands_out_and_none_another_forward_holds() {
        let (held, other) = (reserved_test_port(), reserved_test_port());
        let mut ports = [held, other].into_iter();
        let (port, bound) = fallback(0, &[held], || {
            TcpListener::bind((Ipv4Addr::LOCALHOST, ports.next().unwrap()))
        });
        assert_eq!(
            port, other,
            "a pending forward's port, free to the OS, is not handed out twice"
        );
        assert_eq!(bound, [held, other]);
    }

    /// A server listening on a wildcard of `address`'s family, an IPv6 one in dual mode as Node and most dev servers
    /// open it; `None` on a machine without that family.
    fn wildcard_server(address: SocketAddr) -> Option<(Socket, u16)> {
        let socket = Socket::new(Domain::for_address(address), Type::STREAM, Some(Protocol::TCP)).ok()?;
        if address.is_ipv6() {
            socket.set_only_v6(false).ok()?;
        }
        socket.bind(&address.into()).ok()?;
        socket.listen(1).ok()?;
        let port = socket.local_addr().ok()?.as_socket()?.port();
        Some((socket, port))
    }

    #[test]
    fn a_server_listening_on_a_wildcard_keeps_its_port() {
        let (any_v4, port) = wildcard_server(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).unwrap();
        assert_ne!(forward_port(port, []).unwrap(), port, "0.0.0.0 answers 127.0.0.1 too");
        drop(any_v4);
        if let Some((_any, port)) = wildcard_server(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))) {
            assert_ne!(
                forward_port(port, []).unwrap(),
                port,
                "a dual-stack [::] answers 127.0.0.1 too"
            );
        }
    }

    #[test]
    fn a_port_another_forward_holds_is_not_taken_again() {
        let free = reserved_test_port();
        let port = forward_port(free, [free]).unwrap();
        assert_ne!(port, free, "a forward whose ssh has not bound yet still holds its port");
        assert_ne!(port, 0);
    }

    #[test]
    fn a_forwarded_page_sends_the_host_its_origin_serves() {
        let plan = TunnelPlan::new("http://127.0.0.1:41163/", 41163).unwrap();
        assert_eq!(plan.local_url.as_str(), "http://127.0.0.1:41163/");
        assert_eq!(
            plan.origin_address("http://127.0.0.1:41163/runs"),
            "http://127.0.0.1:41163/runs"
        );
        let plan = TunnelPlan::new("http://localhost:41163/", 41163).unwrap();
        assert_eq!(
            plan.local_url.as_str(),
            "http://127.0.0.1:41163/",
            "loaded on the IPv4 forward, never a server of this machine's own on [::1]"
        );
        assert_eq!(
            plan.origin_address("http://127.0.0.1:41163/"),
            "http://localhost:41163/"
        );
    }

    #[test]
    fn a_zero_target_port_asks_for_a_usable_ephemeral_port() {
        let (port, bound) = fallback(0, &[], || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)));
        assert_ne!(port, 0);
        assert_eq!(bound, [port], "the port the OS handed a loopback bind, free until then");
    }

    #[test]
    fn query_and_fragment_navigation_read_back_on_the_origin() {
        let plan = TunnelPlan::new("https://localhost/", 50123).unwrap();
        for (local, origin) in [
            ("https://127.0.0.1:50123?q=x", "https://localhost?q=x"),
            ("https://127.0.0.1:50123#top", "https://localhost#top"),
            ("https://127.0.0.1:50123.evil/x", "https://127.0.0.1:50123.evil/x"),
        ] {
            assert_eq!(plan.origin_address(local), origin);
        }
    }

    /// A server holding `[::]` with `IPV6_V6ONLY`, as Windows opens one by default, never answers 127.0.0.1, so the
    /// forward listens on the origin's own port beside it; a dual-stack one beside it keeps its port.
    #[test]
    fn an_ipv6_only_server_leaves_its_port_to_the_forward() {
        let Some((only_v6, port)) = ipv6_server(true) else {
            return; // IPv6 is optional on the host.
        };
        assert_eq!(
            forward_port(port, []).unwrap(),
            port,
            "an IPv6-only [::] never answers 127.0.0.1"
        );
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
        drop(only_v6);
        let (_dual, port) = ipv6_server(false).unwrap();
        assert_ne!(
            forward_port(port, []).unwrap(),
            port,
            "a dual-stack [::] answers 127.0.0.1"
        );
    }

    /// A server listening on `[::]`, IPv6-only or dual-stack; `None` on a machine without IPv6. An IPv6-only one
    /// holds no IPv4 port, so it takes a [`reserved_test_port`]: a parallel test's IPv4 bind to port 0 may be handed
    /// the port it got from a bind to port 0 of its own.
    fn ipv6_server(only_v6: bool) -> Option<(Socket, u16)> {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).ok()?;
        socket.set_only_v6(only_v6).ok()?;
        let mut port = if only_v6 { reserved_test_port() } else { 0 };
        // An IPv6 socket of this machine's may hold a port the IPv4 probes find free.
        while let Err(error) = socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into()) {
            if port == 0 || error.kind() != std::io::ErrorKind::AddrInUse {
                return None;
            }
            port = reserved_test_port();
        }
        socket.listen(1).ok()?;
        let port = socket.local_addr().ok()?.as_socket()?.port();
        Some((socket, port))
    }
}
