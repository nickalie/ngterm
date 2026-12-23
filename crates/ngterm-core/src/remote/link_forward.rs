//! Loopback web links clicked in a program on another host (upstream's `ControlServer+LinkForward.swift` and
//! `LinkOpener.forwarding`, #999): a `http://localhost:PORT/…` printed by a remote pane, a scratch running on its
//! row's server or origin or an overlay running an origin job names a server on that host, so this machine opens it at the
//! local end of an ssh forward to that host, once the forward answers, keeping path, query and fragment.
//!
//! - One forward per loopback port on a host serves every click on it ([`ForwardKey`]). A remote window's forward
//!   stays until the window closes; a row attached from another machine has a forward apart from the window's, ended
//!   with the last row that uses it.
//! - The forward is a page tunnel's helper ([`super::page_tunnel`], [`super::ssh::tunnel_command`]): an ssh of its own
//!   with `-L`, which prints the ready line once ssh listens on the local port. As upstream, nothing checks that a
//!   server listens on the host's port: with none, the page opens and does not load. Upstream runs a server window's
//!   forward on that window's shared connection; this build keeps one ssh per forward everywhere, as Windows' OpenSSH
//!   shares no connections, and shares it the same way.
//! - The link opens at 127.0.0.1, also when it named `localhost`, where upstream keeps the link's host: the
//!   forward listens on IPv4 alone, as a page tunnel's does ([`super::page_tunnel`]), and `localhost` here may reach
//!   a server of this machine's own on `[::1]`. A page that keys cookies, OAuth redirects or a certificate to
//!   `localhost` sees another origin. A name under `localhost` stays in the link, as the page tunnel keeps it.
//! - A forward whose ssh fails, or that cannot start, refuses each click waiting for it on its row
//!   ([`RemoteLinkRefusal::ForwardFailed`]), with the address when a program on the origin handed it over
//!   ([`LinkUse::Handed`]) and the refusal panel can show; the next click starts another. A row that goes away first gets no page.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use url::Url;
use uuid::Uuid;

use super::link_click::RemoteLinkRefusal;
use super::page_channel::{ChannelLink, Permits};
use super::page_tunnel::{READY_LINE, TunnelPlan, forward_host, forward_port_for};
use super::replica_page::HelperKey;
use crate::Core;

/// What a forwarded link opens once its forward answers: the route the link policy gave the typed link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkUse {
    /// The desktop's browser.
    Browser,
    /// A web overlay over `session` at `size_percent` of it, or the browser when the overlay cannot take it.
    Overlay { session: Uuid, size_percent: Option<i64> },
    /// The desktop's browser, for an address that a program on the origin handed over: no pane shows it, so a refusal
    /// panel names it when one can show.
    Handed,
}

/// One loopback port on one host. A remote window's forward is that window's, so `window` keeps it apart from an
/// attached row's forward to the same host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ForwardKey {
    window: Option<Uuid>,
    ssh_host: String,
    host: String,
    port: u16,
    /// Whether it carries names under `localhost`, which need `[::1]` too; they share one forward.
    named: bool,
}

/// A click waiting for its forward.
struct Waiter {
    row: Uuid,
    address: String,
    then: LinkUse,
}

/// A forward and the clicks it serves.
struct LinkForward {
    helper: HelperKey,
    link: Box<dyn ChannelLink>,
    permits: Arc<Permits>,
    local_port: u16,
    ready: bool,
    rows: HashSet<Uuid>,
    waiters: Vec<Waiter>,
}

impl LinkForward {
    fn stop(&self) {
        self.link.stop();
        self.permits.close();
    }
}

/// The forwards loopback links open through, and the local addresses waiting for the browser.
#[derive(Default)]
pub(crate) struct LinkForwards {
    forwards: HashMap<ForwardKey, LinkForward>,
    urls: Vec<String>,
}

impl LinkForwards {
    /// The ports this machine's link forwards listen on, ones not answering yet included.
    pub(crate) fn forward_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.forwards.values().map(|forward| forward.local_port)
    }
}

/// `address` at the local end of a forward on `local_port`.
fn local_address(address: &str, local_port: u16) -> Option<Url> {
    TunnelPlan::new(address, local_port).map(|plan| plan.local_url)
}

impl Core {
    /// Opens `address`, clicked in a program running on row `row`'s host, through a forward from this machine to that
    /// host once it answers (upstream's `forwardLoopback`). False for an address that is no loopback web URL, which the
    /// caller opens as typed; a forward that cannot start refuses the click on the row.
    pub fn forward_loopback_link(&mut self, row: Uuid, address: &str, then: LinkUse) -> bool {
        let Some(target) = Url::parse(address)
            .ok()
            .filter(|_| crate::html::names_loopback(address))
            .and_then(|url| Some((forward_host(&url)?, url.port_or_known_default()?)))
        else {
            return false;
        };
        let Some(ssh_host) = self
            .library()
            .store_for_session(row)
            .and_then(|store| store.session(row))
            .and_then(|found| found.remote_host().map(str::to_owned))
        else {
            self.refuse_forward(row, address, then);
            return true;
        };
        let window = self
            .library()
            .window_id_for_session(row)
            .filter(|window| self.library().is_remote_window(*window));
        let key = ForwardKey {
            window,
            ssh_host,
            host: target.0,
            port: target.1,
            named: crate::html::is_localhost_name(address),
        };
        let waiter = Waiter {
            row,
            address: address.to_owned(),
            then,
        };
        if let Some(forward) = self.remote.viewer.link_forwards.forwards.get_mut(&key) {
            forward.rows.insert(row);
            if forward.ready {
                let port = forward.local_port;
                self.open_through_forward(&waiter, port);
            } else {
                forward.waiters.push(waiter);
            }
            return true;
        }
        if let Err(reason) = self.start_link_forward(key, waiter) {
            tracing::info!(%reason, "a clicked loopback link's forward did not start");
            self.refuse_forward(row, address, then);
        }
        true
    }

    fn start_link_forward(&mut self, key: ForwardKey, waiter: Waiter) -> Result<(), String> {
        let held: Vec<u16> = self.held_forward_ports();
        let port = forward_port_for(&waiter.address, key.port, held).map_err(|error| error.to_string())?;
        let plan = TunnelPlan::new(&waiter.address, port).ok_or("not a loopback address")?;
        let argv = super::ssh::tunnel_command(&key.ssh_host, &plan).map_err(|error| format!("{error:?}"))?;
        let started = self.remote.viewer.pages.launch_helper(&argv)?;
        let forward = LinkForward {
            helper: started.key,
            link: started.link,
            permits: started.permits,
            local_port: port,
            ready: false,
            rows: HashSet::from([waiter.row]),
            waiters: vec![waiter],
        };
        self.remote.viewer.link_forwards.forwards.insert(key, forward);
        Ok(())
    }

    /// The ports of every forward of this machine's, a page's or a link's: their ssh may not have bound yet.
    pub(super) fn held_forward_ports(&self) -> Vec<u16> {
        let viewer = &self.remote.viewer;
        viewer
            .pages
            .forward_ports()
            .into_iter()
            .chain(viewer.link_forwards.forward_ports())
            .collect()
    }

    /// Opens `waiter`'s address at the local end of the forward on `local_port`.
    fn open_through_forward(&mut self, waiter: &Waiter, local_port: u16) {
        if let Some(local) = local_address(&waiter.address, local_port) {
            let shown = match waiter.then {
                LinkUse::Overlay { session, size_percent } => {
                    self.open_link_overlay(local.clone(), session, size_percent)
                }
                LinkUse::Browser | LinkUse::Handed => false,
            };
            if !shown {
                self.queue_browser_url(local.into());
            }
        }
    }

    /// A line from a link forward's helper: the ready line opens every click waiting for it. Whether `helper` names a
    /// link forward.
    pub(super) fn link_forward_line(&mut self, helper: HelperKey, line: &[u8]) -> bool {
        let forwards = &mut self.remote.viewer.link_forwards.forwards;
        let Some(forward) = forwards.values_mut().find(|forward| forward.helper == helper) else {
            return false;
        };
        forward.permits.give();
        if forward.ready || line.trim_ascii() != READY_LINE.as_bytes() {
            return true;
        }
        forward.ready = true;
        let port = forward.local_port;
        for waiter in std::mem::take(&mut forward.waiters) {
            self.open_through_forward(&waiter, port);
        }
        true
    }

    /// A link forward's helper ended: the clicks still waiting for it are refused on their rows, and the next click
    /// starts another. Whether `helper` named a link forward.
    pub(super) fn link_forward_closed(&mut self, helper: HelperKey, reason: &str) -> bool {
        let forwards = &mut self.remote.viewer.link_forwards.forwards;
        let ended: Vec<(ForwardKey, LinkForward)> =
            forwards.extract_if(|_, forward| forward.helper == helper).collect();
        for (key, forward) in &ended {
            tracing::info!(%reason, port = key.port, "a loopback link's forward ended");
            forward.stop();
        }
        let named = !ended.is_empty();
        for waiter in ended.into_iter().flat_map(|(_, forward)| forward.waiters) {
            self.refuse_forward(waiter.row, &waiter.address, waiter.then);
        }
        named
    }

    /// Refuses `address` on row `row`, as its forward failed; the refusal names a handed address.
    fn refuse_forward(&mut self, row: Uuid, address: &str, then: LinkUse) {
        let named = (then == LinkUse::Handed).then_some(address);
        self.refuse_remote_link_naming(row, RemoteLinkRefusal::ForwardFailed, named);
    }

    /// Row `row` went away: its clicks still waiting open nothing, and an attached row's forward ends once no row uses
    /// it; a remote window's forward stays until the window closes ([`Core::stop_link_forwards`]).
    pub(super) fn release_link_forwards(&mut self, row: Uuid) {
        let forwards = &mut self.remote.viewer.link_forwards.forwards;
        let mut ended = Vec::new();
        for (key, forward) in forwards.iter_mut() {
            forward.waiters.retain(|waiter| waiter.row != row);
            if key.window.is_none() {
                forward.rows.remove(&row);
                if forward.rows.is_empty() {
                    ended.push(key.clone());
                }
            }
        }
        for key in ended {
            if let Some(forward) = forwards.remove(&key) {
                forward.stop();
            }
        }
    }

    /// Ends the forwards of remote window `window`, which is closing.
    pub(crate) fn stop_link_forwards(&mut self, window: Uuid) {
        self.remote.viewer.link_forwards.forwards.retain(|key, forward| {
            let keep = key.window != Some(window);
            if !keep {
                forward.stop();
            }
            keep
        });
    }

    /// Ends every link forward of this machine (upstream's `stopAll`, the quit path): the clicks still waiting open
    /// nothing.
    pub(crate) fn stop_all_link_forwards(&mut self) {
        for (_, forward) in self.remote.viewer.link_forwards.forwards.drain() {
            forward.stop();
        }
    }

    /// Opens `address`, which a program on row `row`'s origin asked for ([`super::frames::Body::UrlOpen`]), in this
    /// machine's browser: a loopback address through a forward to that host, as a click on it would, and any other
    /// http or https address as it is. Anything else, and an address for a row gone, opens nothing.
    pub(crate) fn open_presented_url(&mut self, row: Uuid, address: &str) {
        if self.presented_session(row).is_none() || crate::html::web_url(address).is_none() {
            tracing::debug!(%row, "an address from the origin is not opened");
            return;
        }
        if !self.forward_loopback_link(row, address, LinkUse::Handed) {
            self.queue_browser_url(address.to_owned());
        }
    }

    /// Queues `url` for this machine's browser, which the frontend opens at its next settle ([`Self::take_link_urls`]).
    pub(crate) fn queue_browser_url(&mut self, url: String) {
        self.remote.viewer.link_forwards.urls.push(url);
    }

    /// The addresses for the desktop's browser (forwarded links' local ones, and those origins handed over), taken
    /// once.
    pub fn take_link_urls(&mut self) -> Vec<String> {
        std::mem::take(&mut self.remote.viewer.link_forwards.urls)
    }
}
