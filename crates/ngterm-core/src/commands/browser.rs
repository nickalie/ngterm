//! `browser.links` and `browser.clear` (upstream's `ControlDispatcher+Browser.swift` and the app's `linkOpenMode` /
//! `clearBrowser`): one saved store and one link-open setting serve every window, so a target or `--window` is
//! refused before anything runs. `browser.clear` empties the saved store through the frontend's web views and answers
//! once the web engine is done, polling as upstream awaits `removeData`.
//!
//! `browser.open` is this build's addition: a program in a session (through `BROWSER` or the `xdg-open` stand-in a
//! pane gets, `ngterm_term::opener`) opens a web address in the browser of the machine that shows the pane it
//! runs in. A pane that presents remotely hands it to the viewer that leads that pane, over the presentation stream
//! ([`Core::present_url_remotely`]); else this machine's browser opens it, and a headless origin, which has none,
//! refuses it so the program can print the address itself.

use ngterm_proto::command::BrowserCmd;
use ngterm_proto::{Command, ControlResult, Request, Response};

use super::surface::POLL_INTERVAL;
use super::{Outcome, args_of};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::html::{ClearProgress, HtmlHost, StoreClear, errors};
use crate::persist::settings::LinkOpenMode;
use crate::resolve::Resolver;

/// `browser.open` with no address.
pub const OPEN_NEEDS_URL: &str = "browser.open requires a URL";
/// `browser.open` on a headless origin whose session no viewer that opens addresses shows.
pub const OPEN_NO_VIEWER: &str = "browser.open: no viewer shows this session to open the address in";

/// Refuses a target or `--window`: `browser.links` and `browser.clear` are app-global.
fn refuse_scope(cmd: BrowserCmd, request: &Request) -> Result<(), ControlError> {
    if request.target.is_some() || args_of(request).window.is_some() {
        return Err(ControlError::rejected(format!(
            "{} takes no target or --window",
            Command::Browser(cmd).wire_name()
        )));
    }
    Ok(())
}

/// `browser.links [MODE]` (`browser`, `overlay`, `overlay95`, `overlay75` or `overlay50`): sets where a clicked web
/// link in a terminal opens, through the settings setter (the default `browser` is stored as no value), and answers
/// the effective mode; without a mode it only reads it.
pub(crate) fn links(core: &mut Core, request: &Request) -> Outcome {
    refuse_scope(BrowserCmd::Links, request)?;
    if let Some(raw) = args_of(request).mode.as_deref() {
        let mode =
            LinkOpenMode::from_raw(raw).ok_or_else(|| ControlError::rejected(format!("invalid link mode: {raw}")))?;
        core.update_settings(|settings| {
            if settings.effective_link_open_mode() != mode {
                settings.link_open_mode = (mode != LinkOpenMode::Browser).then(|| mode.raw().to_owned());
            }
        });
    }
    Ok(ControlResult::text(core.settings().effective_link_open_mode().raw()))
}

/// `browser.open URL`: opens an absolute http or https address for the session the target names and its pane
/// `--pane-id` names (the caller's, as the opener sends them; else the primary pane) in the browser of the machine that
/// shows that pane: the viewer's for a pane that presents remotely, else this machine's; a headless origin with no such viewer refuses it. Answers the session's id.
pub(crate) fn open(core: &mut Core, request: &Request) -> Outcome {
    let args = args_of(request);
    let raw = args
        .url
        .as_deref()
        .filter(|url| !url.is_empty())
        .ok_or_else(|| ControlError::rejected(OPEN_NEEDS_URL))?;
    let url = crate::html::web_url(raw)
        .ok_or_else(|| ControlError::rejected(format!("browser.open: not an http or https address: {raw}")))?;
    let session = Resolver::new(core.library())
        .session(request.target.as_deref(), args.window.as_deref())?
        .session;
    if core.present_url_remotely(session, args.pane_id.as_deref(), url.as_str()) {
        return Ok(super::with_id(session));
    }
    if core.presenter_only() {
        return Err(ControlError::rejected(OPEN_NO_VIEWER));
    }
    core.queue_browser_url(url.into());
    Ok(super::with_id(session))
}

/// `browser.clear`: removes every cookie and all site data the saved store holds. Refused while a clear runs, while
/// persistent pages are open, and when the profile cannot be read; a store never created is left uncreated.
pub(crate) fn begin_clear(core: &mut Core, request: &Request) -> Dispatched {
    if let Err(error) = refuse_scope(BrowserCmd::Clear, request) {
        return Dispatched::done(Err(error));
    }
    let started = core.html_host().map_or_else(
        || Err(errors::PERSISTENT_UNAVAILABLE.to_owned()),
        HtmlHost::clear_saved_store,
    );
    match started {
        Err(failure) => Dispatched::done(Err(ControlError::rejected(format!("browser.clear: {failure}")))),
        Ok(StoreClear::Nothing) => Dispatched::Done(Response::success()),
        Ok(StoreClear::Started) => wait_cleared(),
    }
}

/// Answers once the web engine finished emptying the store, with its error when it could not.
fn wait_cleared() -> Dispatched {
    Dispatched::Pending {
        after: POLL_INTERVAL,
        resume: Box::new(|core: &mut Core| {
            match core
                .html_host()
                .map_or(ClearProgress::Done, HtmlHost::saved_store_clear)
            {
                ClearProgress::Running => wait_cleared(),
                ClearProgress::Done => Dispatched::Done(Response::success()),
                ClearProgress::Failed(failure) => {
                    Dispatched::done(Err(ControlError::rejected(format!("browser.clear: {failure}"))))
                }
            }
        }),
    }
}
