//! The core a page's posted reports land in, run by the test: shared by every engine's page and registry tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ngterm_core::Core;
use ngterm_core::html::HtmlOverlay;
use uuid::Uuid;

use crate::state::{AppState, Poster};

/// A queued main-loop boundary, so page reports run against the same model the app uses.
#[derive(Default)]
struct Posted(Mutex<Vec<ngterm_host::MainTask<AppState>>>);

impl ngterm_host::MainLoop<AppState> for Posted {
    fn post(&self, task: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }
    fn post_after(&self, _: Duration, _: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        Ok(())
    }
}

/// A core holding one overlay in one session, a page's posted reports waiting for [`Model::drain`].
pub(crate) struct Model {
    pub(crate) state: AppState,
    pub(crate) window: Uuid,
    pub(crate) session: Uuid,
    posted: Arc<Posted>,
    main_loop: Arc<dyn ngterm_host::MainLoop<AppState>>,
}

impl Model {
    /// A core showing `overlay`.
    pub(crate) fn new(overlay: &HtmlOverlay) -> Self {
        Self::showing(overlay, false)
    }

    /// A core showing `overlay` as the page of a page session.
    pub(crate) fn page_row(overlay: &HtmlOverlay) -> Self {
        Self::showing(overlay, true)
    }

    fn showing(overlay: &HtmlOverlay, page_row: bool) -> Self {
        let mut library = ngterm_core::model::WindowLibrary::seeded("/tmp");
        let window = library.active_window_id().unwrap();
        let store = library.store_mut(window).unwrap();
        let session = if page_row {
            let workspace = store.workspaces()[0].id();
            let spec = ngterm_core::model::NewSession {
                content: ngterm_core::model::SessionContent::Page,
                ..ngterm_core::model::NewSession::at_cwd("/tmp")
            };
            store.add_session(workspace, spec).unwrap()
        } else {
            store.sessions().next().unwrap().id()
        };
        store
            .open_html_overlay(session, None, overlay.clone(), None, None)
            .unwrap();
        let core = Core::new(
            ngterm_core::CoreConfig {
                app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
                capabilities: Vec::new(),
            },
            ngterm_core::CoreState {
                library,
                ..Default::default()
            },
        );
        let posted = Arc::new(Posted::default());
        let main_loop: Arc<dyn ngterm_host::MainLoop<AppState>> = posted.clone();
        Self {
            state: AppState::new(core),
            window,
            session,
            posted,
            main_loop,
        }
    }

    pub(crate) fn poster(&self) -> Poster {
        Arc::downgrade(&self.main_loop)
    }

    /// How many posted tasks wait for [`Model::drain`].
    pub(crate) fn pending(&self) -> usize {
        self.posted.0.lock().unwrap().len()
    }

    /// Runs the posted tasks.
    pub(crate) fn drain(&mut self) {
        let tasks = std::mem::take(&mut *self.posted.0.lock().unwrap());
        for task in tasks {
            task(&mut self.state);
        }
    }

    /// The overlay as the core holds it.
    pub(crate) fn overlay(&self) -> &HtmlOverlay {
        self.state
            .core
            .library()
            .store(self.window)
            .unwrap()
            .html_overlay(self.session, None)
            .unwrap()
    }

    /// Whether the session's overlays are hidden.
    #[cfg(target_os = "linux")]
    pub(crate) fn session_overlay_hidden(&self) -> bool {
        self.state
            .core
            .library()
            .store(self.window)
            .unwrap()
            .session(self.session)
            .unwrap()
            .overlay_hidden(None)
    }
}
