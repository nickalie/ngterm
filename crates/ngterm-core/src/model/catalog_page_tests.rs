//! A remote window's page rows on a bare store (upstream's `AppStoreReplicaPageTests` catalog page cases).

use std::collections::HashSet;

use uuid::Uuid;

use crate::catalog::fixture::{page_row, session, workspace};
use crate::catalog::frames::CatalogPane;
use crate::html::{HtmlLoadState, HtmlOverlay, HtmlPageFlags, HtmlSource, ReplicaContent};
use crate::model::{AppStore, CatalogRowCommands, CatalogRowContext};

struct Commands;

impl CatalogRowCommands for Commands {
    fn attach(&mut self, pane: &CatalogPane, _claim: bool) -> String {
        format!("attach {}", pane.daemon)
    }

    fn claim_running(&mut self, _pane: Uuid, _session: Uuid) {}

    fn scratch(&mut self, pane: &CatalogPane, _session: Uuid) -> String {
        format!("scratch {}", pane.daemon)
    }

    fn ended(&mut self) -> String {
        "ended".to_owned()
    }
}

/// A store holding one page row and one terminal row of a remote window.
fn store() -> (AppStore, Uuid, Uuid) {
    let mut store = AppStore::new();
    let (page, terminal) = (page_row(), session("shell"));
    let w = Uuid::new_v4();
    let catalog = vec![workspace(w, "w", vec![page.clone(), terminal.clone()])];
    store.prepare_catalog_workspaces(&catalog, &HashSet::new());
    let mut commands = Commands;
    let mut context = CatalogRowContext {
        host: "box",
        protocol: 1,
        headless: true,
        commands: &mut commands,
    };
    store.insert_catalog_session(&page, w, 0, &mut context);
    store.insert_catalog_session(&terminal, w, 1, &mut context);
    store.finish_catalog_workspaces(&catalog);
    (store, page.id(), terminal.id())
}

fn view() -> HtmlOverlay {
    let source = HtmlSource::Replica {
        path: "/srv/report.html".to_owned(),
        content: ReplicaContent::Html,
    };
    HtmlOverlay {
        replica_of: Some(Uuid::new_v4()),
        ..HtmlOverlay::new(source, HtmlPageFlags::default())
    }
}

fn shown(store: &AppStore, row: Uuid) -> Option<HtmlOverlay> {
    store.session(row)?.overlay.page().cloned()
}

#[test]
fn a_page_row_shows_its_servers_page_and_a_new_view_replaces_the_old_one_in_the_same_row() {
    let (mut store, row, _) = store();
    let first = view();
    store
        .show_catalog_page(row, first.clone(), Some("#102030".to_owned()))
        .unwrap();
    assert_eq!(shown(&store, row).map(|page| page.id), Some(first.id));
    assert!(shown(&store, row).unwrap().row, "the page is the row's own");

    let second = view();
    store.show_catalog_page(row, second.clone(), None).unwrap();

    assert_eq!(shown(&store, row).map(|page| page.id), Some(second.id));
    assert!(store.session(row).is_some(), "the row stays");
}

#[test]
fn a_refusal_shows_as_the_rows_failed_page_once_and_the_row_stays() {
    let (mut store, row, _) = store();
    store.show_catalog_page(row, view(), None).unwrap();

    store.show_catalog_page_refusal("waiting for box", row);

    let failed = shown(&store, row).unwrap();
    assert_eq!(
        failed.source,
        HtmlSource::Unreadable {
            reason: "waiting for box".to_owned()
        }
    );
    assert_eq!(failed.load_state, HtmlLoadState::Failed);
    assert_eq!(failed.load_error.as_deref(), Some("waiting for box"));
    store.show_catalog_page_refusal("waiting for box", row);
    assert_eq!(
        shown(&store, row).map(|page| page.id),
        Some(failed.id),
        "the same reason leaves the page as it is"
    );
    store.show_catalog_page_refusal("box cannot be reached, retrying", row);
    assert_ne!(shown(&store, row).map(|page| page.id), Some(failed.id));
    assert!(store.session(row).is_some());
}

#[test]
fn only_a_page_row_of_a_remote_window_takes_its_servers_page() {
    let (mut store, _, terminal) = store();
    assert!(store.show_catalog_page(terminal, view(), None).is_err());
    store.show_catalog_page_refusal("waiting for box", terminal);
    assert!(shown(&store, terminal).is_none());

    let w = store.workspaces()[0].id();
    let local = store
        .add_session(
            w,
            crate::model::NewSession {
                content: crate::model::SessionContent::Page,
                ..crate::model::NewSession::at_cwd("/home/u")
            },
        )
        .unwrap();
    assert!(store.catalog_page_row(local).is_none());
    assert!(store.show_catalog_page(local, view(), None).is_err());
}
