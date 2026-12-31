//! A page that asks for addresses ahead of a navigation reaches no other port of its host. `WebKit` prefetches only from
//! the page's own origin, over https, and checks each redirect again, so the app adds no rule of its own on Linux.

use ngterm_wpe::{Load, Settings};

use crate::cases::Context;
use crate::support::{Harness, Outcome, ensure};

#[path = "../../../ngterm-gpui/src/html_overlay/ahead_site.rs"]
mod ahead_site;
use ahead_site::{AHEAD, AheadSite, NEXT_TITLE};

pub fn own_port_only(h: &Harness, _: &Context) -> Outcome {
    for javascript in [true, false] {
        let site = AheadSite::start().map_err(|err| format!("no local server: {err}"))?;
        let view = h.view(h.ephemeral(), Settings::overlay(javascript));
        h.load(view, Load::Uri(site.address()))?;
        h.idle(AHEAD, |_| None)?;
        let (own, other) = (site.own(), site.other());
        ensure(own.iter().any(|request| request.path == "/rules-prefetch"), || {
            format!("the page's rules never loaded, javascript={javascript}: {own:?}")
        })?;
        ensure(other.is_empty(), || {
            format!("a load ahead reached another port, javascript={javascript}: {other:?}")
        })?;
        h.click(view, 10.0, 10.0);
        h.title(view, NEXT_TITLE)?;
        h.host.close_view(view);
        h.forget(view);
    }
    Ok(())
}
