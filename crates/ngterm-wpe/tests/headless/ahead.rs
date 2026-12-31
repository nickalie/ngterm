//! `WebKit` loads nothing ahead for a page over plain HTTP, without a rule of the app. An HTTPS page is not covered.

use ngterm_wpe::{Load, Settings};

use crate::cases::Context;
use crate::support::{Harness, Outcome, ensure};

#[path = "../../../ngterm-gpui/src/html_overlay/ahead_site.rs"]
mod ahead_site;
use ahead_site::{AHEAD, AheadSite, NEXT_TITLE};

pub fn nothing_over_http(h: &Harness, _: &Context) -> Outcome {
    for javascript in [true, false] {
        let site = AheadSite::start().map_err(|err| format!("no local server: {err}"))?;
        let view = h.view(h.ephemeral(), Settings::overlay(javascript));
        h.load(view, Load::Uri(site.address()))?;
        h.idle(AHEAD, |_| None)?;
        let (own, ahead) = (site.own(), site.ahead());
        ensure(own.iter().any(|path| path == "/rules-prefetch"), || {
            format!("the page's rules never loaded, javascript={javascript}: {own:?}")
        })?;
        ensure(ahead.is_empty(), || {
            format!("addresses loaded ahead, javascript={javascript}: {ahead:?}")
        })?;
        h.click(view, 10.0, 10.0);
        h.title(view, NEXT_TITLE)?;
        h.host.close_view(view);
        h.forget(view);
    }
    Ok(())
}
