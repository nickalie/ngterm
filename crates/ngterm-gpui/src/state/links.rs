//! A clicked terminal link carried out (upstream's `LinkOpener`, `ControlServer+TextPage.openTextLink`): the link
//! policy decides the route under the link-open setting and the click's chord ([`ClickIntent`]); a link only the file
//! system can resolve (a `path:line` location, a relative path) is looked up off the main thread, the first existing
//! candidate winning, and one with no candidate on disk keeps the route it has as typed. A reveal chord selects the
//! file a local route names in the file manager after that guarded routing, and leaves a web link to its web route.
//! A local document or text page is read off the main thread before it takes its slot, a clicked log only for the
//! lines its page shows; a refused open reveals it. A plain click on a detected link to a regular file a page would
//! show runs the keymap's `open` rule for it instead, with the clicked terminal's context (upstream's `carryOut`).

use std::path::{Path, PathBuf};

use ngterm_core::html::HtmlSource;
use ngterm_core::keymap::SurfaceOwner;
use ngterm_core::link_policy::{self, ClickIntent, ClickOrigin, ClickSource, LinkLocation, Route};
use ngterm_core::persist::settings::LinkOpenMode;
use ngterm_core::remote::link_forward::LinkUse;
use uuid::Uuid;

use super::{AppState, post};

/// A local document a click shows over its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Document {
    Image,
    Markdown,
    /// A clicked HTML file, shown with no file grant, bridge or page JavaScript.
    Html,
    Pdf,
    /// A text page marked at its line.
    Text(Option<i64>),
    /// A clicked log, shown as a log page following its file's end (upstream's `opensAsLog`).
    Log,
}

impl Document {
    fn source(self, path: &Path) -> HtmlSource {
        let path = path.to_string_lossy().into_owned();
        match self {
            Self::Image => HtmlSource::Image { path },
            Self::Markdown => HtmlSource::Markdown { path },
            Self::Html => HtmlSource::Document { path },
            Self::Pdf => HtmlSource::Pdf { path },
            Self::Text(line) => HtmlSource::Text { path, line },
            Self::Log => HtmlSource::Text { path, line: None },
        }
    }
}

/// Who ran the clicked program: the clicked pane's identity, which a remote pane's forwarded click names, and the
/// row whose host runs the program, whose loopback a web link then names; the session terminal clicked, whose context
/// an `open` rule runs with, and what produced the link.
#[derive(Debug, Clone)]
struct Clicked {
    pane: Option<Uuid>,
    remote: Option<Uuid>,
    owner: Option<SurfaceOwner>,
    source: ClickSource,
}

impl Default for Clicked {
    fn default() -> Self {
        Self {
            pane: None,
            remote: None,
            owner: None,
            source: ClickSource::Other,
        }
    }
}

/// What produced a link the terminal opens: a click on a detected or OSC 8 link, or a file it wrote of its screen
/// (upstream's `ClickSource.init`).
fn click_source(kind: crate::terminal::LinkKind) -> ClickSource {
    match kind {
        crate::terminal::LinkKind::Url => ClickSource::Detected,
        crate::terminal::LinkKind::Osc8 => ClickSource::Osc8,
        crate::terminal::LinkKind::WrittenFile => ClickSource::Other,
    }
}

/// The address a web route opens and how.
fn web_use(route: &Route) -> Option<(&str, LinkUse)> {
    match route {
        Route::Browser(url) => Some((url, LinkUse::Browser)),
        Route::Overlay {
            url,
            session,
            size_percent,
        } => Some((
            url,
            LinkUse::Overlay {
                session: *session,
                size_percent: *size_percent,
            },
        )),
        _ => None,
    }
}

impl AppState {
    /// A link clicked in a terminal with no directory of its own to resolve a relative link against (a HUD, the quick
    /// terminal): [`Self::follow_link_at`]. A program overlay goes through [`Self::follow_overlay_link`].
    pub fn follow_link(&mut self, raw: &str, origin: ClickOrigin, intent: ClickIntent) {
        self.follow_link_at(raw, origin, None, intent, Clicked::default());
    }

    /// A link clicked in the program overlay `owner` names: one running a job of the session's origin
    /// ([`ngterm_core::Core::overlay_runs_on_origin`]) opens a loopback address on that host.
    pub fn follow_overlay_link(
        &mut self,
        raw: &str,
        owner: SurfaceOwner,
        runs_on_origin: bool,
        intent: ClickIntent,
        kind: crate::terminal::LinkKind,
    ) {
        let clicked = Clicked {
            pane: None,
            remote: runs_on_origin.then_some(owner.session()),
            owner: Some(owner),
            source: click_source(kind),
        };
        self.follow_link_at(raw, ClickOrigin::ProgramOverlay, None, intent, clicked);
    }

    /// A link clicked in a session's pane or scratch terminal: a detected link (`LinkKind::Url`) resolves a relative
    /// path against the local pane's reported directory, or the scratch's start or reported directory.
    /// An OSC 8 URI stays as written. A remote pane's paths name files on the origin, which opens them for this machine
    /// ([`ngterm_core::remote::link_click`]), and so do those of a scratch running on its row's server or origin, which
    /// its clicks name by that host's identity. A loopback web link clicked in a program on another host opens through
    /// a forward to that host ([`ngterm_core::remote::link_forward`]).
    pub fn follow_pane_link(
        &mut self,
        raw: &str,
        session: Uuid,
        token: &str,
        intent: ClickIntent,
        kind: crate::terminal::LinkKind,
    ) {
        let Some(click) = self.core.pane_click(session, token) else {
            return;
        };
        if let Some(id) = click.session_link(raw) {
            if intent != ClickIntent::Reveal && self.core.follow_session_link(id, click.origin, click.pane) {
                self.settle();
            }
            return;
        }
        let Some(found) = self
            .core
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return;
        };
        let scratch = click.scratch;
        let cwd = (kind == crate::terminal::LinkKind::Url)
            .then(|| {
                // The raw report, so the control-character guard of `locations` still applies; a scratch that has
                // not reported yet uses its start directory.
                let reported = self.link_directories.get(&(session, token.to_owned())).cloned();
                if !scratch {
                    reported
                } else if found.catalog_scratch.is_some() {
                    // a remote window's scratch runs on its server, whose directories name nothing here
                    None
                } else {
                    reported.or_else(|| Some(found.cwd_for(ngterm_core::model::StatusPane::Scratch).to_owned()))
                }
            })
            .flatten();
        let clicked = Clicked {
            pane: click.pane,
            remote: click.runs_remotely.then_some(session),
            owner: Some(SurfaceOwner::Pane {
                session,
                token: token.to_owned(),
            }),
            source: click_source(kind),
        };
        self.follow_link_at(raw, click.origin, cwd.as_deref(), intent, clicked);
    }

    /// Carries out a clicked link (upstream's `LinkOpener.follow`): the route under the link-open setting, or under
    /// browser mode for the browser chord; the candidates [`link_policy::locations`] offers are stat'ed on a worker.
    fn follow_link_at(
        &mut self,
        raw: &str,
        origin: ClickOrigin,
        cwd: Option<&str>,
        intent: ClickIntent,
        clicked: Clicked,
    ) {
        let mode = if intent == ClickIntent::Browser {
            LinkOpenMode::Browser
        } else {
            self.core.settings().effective_link_open_mode()
        };
        let reveal = intent == ClickIntent::Reveal;
        let candidates = link_policy::locations(raw, origin, cwd);
        if candidates.is_empty() {
            let route = link_policy::route(raw, mode, origin);
            if let Route::ForwardRemote { raw, session } = route {
                // only a plain click on a detected link may run an `open` rule on the origin's file
                let ruled = clicked.source == ClickSource::Detected && intent == ClickIntent::Normal;
                let click = ngterm_core::remote::link_click::RemoteLinkClick {
                    raw,
                    session,
                    pane: clicked.pane,
                    mode,
                    owner: clicked.owner.filter(|_| ruled),
                };
                self.core.forward_remote_link_click(&click, reveal);
                self.settle();
                return;
            }
            self.carry_out_click(raw, route, None, intent, clicked);
            return;
        }
        let poster = self.poster.clone();
        let raw = raw.to_owned();
        self.spawn_link_work(move || {
            let (route, line) = link_policy::resolved_link(&raw, &candidates, mode, origin, |path| {
                Path::new(path).try_exists().is_ok_and(|exists| exists)
            });
            post(&poster, move |state: &mut AppState| {
                if state.quitting {
                    return;
                }
                state.carry_out_click(&raw, route, line, intent, clicked);
            });
        });
    }

    /// Runs the `open` rule a plain click on a detected link to a page's file takes, once a worker proved the file
    /// regular, at the `line` the click named; any other click, and a file that is not regular, follows its route.
    fn carry_out_click(&mut self, raw: &str, route: Route, line: Option<i64>, intent: ClickIntent, clicked: Clicked) {
        let reveal = intent == ClickIntent::Reveal;
        let Clicked {
            remote, owner, source, ..
        } = clicked;
        let ruled = owner.and_then(|owner| {
            let file = link_policy::opener_file(&route, source, intent)?;
            let name = file.file_name()?.to_string_lossy();
            let rule = self.core.keymap().opener_for_file(&name)?.clone();
            Some((owner, file.to_path_buf(), rule))
        });
        let Some((owner, file, rule)) = ruled else {
            return self.carry_out(raw, route, reveal, remote);
        };
        let poster = self.poster.clone();
        let raw = raw.to_owned();
        self.spawn_link_work(move || {
            let regular = ngterm_core::bounded_file::checked(&file, usize::MAX).is_ok();
            post(&poster, move |state: &mut AppState| {
                if state.quitting {
                    return;
                }
                if !regular {
                    return state.carry_out(&raw, route, reveal, remote);
                }
                let location = LinkLocation {
                    path: file.to_string_lossy().into_owned(),
                    line,
                };
                let _ = state.core.run_opener(&rule, &location, &owner);
                state.settle();
            });
        });
    }

    /// Does what `route` says; with `reveal`, a local route's file is revealed instead (upstream's `preview`). A web
    /// route clicked in a program on row `remote`'s host reaches a loopback address there through a forward.
    fn carry_out(&mut self, raw: &str, route: Route, reveal: bool, remote: Option<Uuid>) {
        if reveal && let Some(file) = route.local_file() {
            self.frontend.reveals.push(file.to_path_buf());
            return;
        }
        if let Some(row) = remote
            && let Some((url, then)) = web_use(&route)
            && self.core.forward_loopback_link(row, url, then)
        {
            self.settle();
            return;
        }
        let log = route.opens_as_log();
        match route {
            Route::Overlay {
                url,
                session,
                size_percent,
            } => {
                let shown = url::Url::parse(&url)
                    .is_ok_and(|parsed| self.core.open_link_overlay(parsed, session, size_percent));
                if shown {
                    self.settle();
                } else {
                    self.frontend.open_urls.push(url);
                }
            }
            Route::Image { path, session } => self.open_document_link(path, session, None, Document::Image),
            Route::Markdown {
                path,
                session,
                size_percent,
            } => self.open_document_link(path, session, size_percent, Document::Markdown),
            Route::Document {
                path,
                session,
                size_percent,
            } => self.open_document_link(path, session, size_percent, Document::Html),
            Route::Pdf {
                path,
                session,
                size_percent,
            } => self.open_document_link(path, session, size_percent, Document::Pdf),
            Route::Text {
                path,
                line,
                session,
                size_percent,
            } => {
                // a presenting machine without live text pages is handed the plain page it can show
                let document = if log && self.core.click_opens_log(session) {
                    Document::Log
                } else {
                    Document::Text(line)
                };
                self.open_document_link(path, session, size_percent, document);
            }
            // a remote pane has no candidates to look up, so its click never waits for this
            Route::SelectSession(_) | Route::ForwardRemote { .. } => {}
            Route::Browser(url) => self.frontend.open_urls.push(url),
            Route::Reveal(path) => self.frontend.reveals.push(path),
            Route::Ignore => tracing::debug!(raw, "link click ignored by the link policy"),
        }
    }

    /// Shows a local document over `session` once a worker read it, the slot checked again then; a refused or failed
    /// open reveals the file.
    pub(super) fn open_document_link(
        &mut self,
        path: PathBuf,
        session: Uuid,
        size_percent: Option<i64>,
        document: Document,
    ) {
        if !self.core.can_show_link_overlay(session) {
            self.frontend.reveals.push(path);
            return;
        }
        let poster = self.poster.clone();
        let home = self.core.library().home().to_owned();
        self.spawn_link_work(move || {
            let checked = match document {
                Document::Image => ngterm_app::documents::probe_image(&path).map(Some),
                Document::Markdown => ngterm_app::documents::check_markdown(&path).map(|()| None),
                Document::Html => ngterm_app::documents::check_document(&path).map(|()| None),
                Document::Pdf => ngterm_core::html::pdf_page::check(&path).map(|()| None),
                Document::Text(_) => ngterm_app::documents::check_text(&path).map(|()| None),
                Document::Log => {
                    ngterm_app::documents::check_log(&path, ngterm_core::html::text_page::DEFAULT_TAIL).map(|()| None)
                }
            };
            // a clicked Markdown file follows its links in its folder, the grant read with the file
            let links = (document == Document::Markdown && checked.is_ok())
                .then(|| ngterm_core::html::markdown_page::link_grant(&path.to_string_lossy(), &home))
                .flatten();
            post(&poster, move |state: &mut AppState| {
                if state.quitting {
                    return;
                }
                let source = document.source(&path);
                let shown = checked.is_ok_and(|probe| match (document, source) {
                    (Document::Log, HtmlSource::Text { path, .. }) => {
                        state.core.open_log_link(path, session, size_percent)
                    }
                    (Document::Markdown, HtmlSource::Markdown { path }) => {
                        state.core.open_markdown_link(path, session, size_percent, links)
                    }
                    (_, source) => state.core.open_document_link(source, session, size_percent, probe),
                });
                if shown {
                    state.settle();
                } else {
                    state.frontend.reveals.push(path);
                }
            });
        });
    }

    /// Runs `work` on a worker thread: opening a file on slow storage can block.
    #[cfg_attr(
        not(test),
        expect(
            clippy::unused_self,
            reason = "a test build keeps the worker's handle to wait for it"
        )
    )]
    fn spawn_link_work(&mut self, work: impl FnOnce() + Send + 'static) {
        let handle = std::thread::spawn(work);
        #[cfg(test)]
        self.link_lookups.push(handle);
        #[cfg(not(test))]
        drop(handle);
    }

    /// Waits for every link lookup and document read started so far, whose results are then posted.
    #[cfg(test)]
    pub(crate) fn join_link_work(&mut self) {
        for handle in std::mem::take(&mut self.link_lookups) {
            handle.join().expect("a link worker");
        }
    }
}
