//! Interface: which title-bar and sidebar chrome elements show, two toggles per row as upstream lays them out, the
//! sidebar in inactive windows in the Sidebar grid's last cell, and the session info picker under it (upstream's
//! `InterfaceSettingsView`). Each element's toggle leads with its control's glyph at rest
//! ([`crate::interface_glyph`]), the text-only elements' slot left empty and listed first
//! ([`InterfaceElement::settings_order`], #810).

use ngterm_core::persist::settings::{InterfaceElement, SessionInfoDisplay};
use ngterm_core::settings_model::{InterfaceChange, SettingsChange};

use super::Snapshot;
use super::form::{Item, Section, picker, toggle};

fn change(change: InterfaceChange) -> SettingsChange {
    SettingsChange::Interface(change)
}

/// The page's sections.
#[must_use]
pub fn sections(snapshot: &Snapshot) -> Vec<Section> {
    vec![
        Section::new("Title Bar", elements(snapshot, true)).two_columns(),
        Section::new("Sidebar", sidebar_items(snapshot)).two_columns(),
    ]
}

/// The Sidebar section's grid: its elements' toggles, an odd count, the active-window toggle in the half they leave
/// (its glyph slot left empty so its label lines up with the glyph rows'), then the info picker on a row of its own.
fn sidebar_items(snapshot: &Snapshot) -> Vec<Item> {
    let settings = &snapshot.settings;
    let mut items = elements(snapshot, false);
    items.push(
        toggle(
            "settings-auto-hide-inactive-sidebars",
            "Active window only",
            settings.auto_hide_sidebar_inactive_windows.unwrap_or(false),
            |on| change(InterfaceChange::AutoHideSidebarInactiveWindows(on)),
        )
        .help("Show the sidebar only in the frontmost window, so it moves with focus")
        .leading(None),
    );
    items.push(
        picker(
            "settings-session-info-display",
            "Session info",
            &SessionInfoDisplay::ALL
                .iter()
                .map(|display| (display.display_name(), *display))
                .collect::<Vec<_>>(),
            &settings.effective_session_info_display(),
            |display| change(InterfaceChange::SessionInfoDisplay(display)),
        )
        .help("Where a session's info line shows under its name: always, in the flagged view only, or never")
        .leading(None),
    );
    items
}

/// One toggle per element of the title bar (or the sidebar): on is shown, so hiding a default-shown element is the edit
/// that writes.
fn elements(snapshot: &Snapshot, title_bar: bool) -> Vec<Item> {
    InterfaceElement::settings_order(title_bar)
        .into_iter()
        .map(|element| {
            toggle(
                &format!("settings-interface-{}", element.raw()),
                element.display_name(),
                !snapshot.settings.is_interface_element_hidden(element),
                move |visible| change(InterfaceChange::ElementVisible { element, visible }),
            )
            .leading(crate::interface_glyph::of(element))
            .help(element_help(element))
        })
        .collect()
}

/// An element's hover help (upstream's `InterfaceSettingsView.help`): a match, so a new element cannot ship without one.
fn element_help(element: InterfaceElement) -> &'static str {
    match element {
        InterfaceElement::SidebarToggle => "Title-bar button that shows and hides the sidebar",
        InterfaceElement::BackForward => {
            "Title-bar buttons that go back and forward through the sessions visited in the window"
        }
        InterfaceElement::WorkspaceName => {
            "The workspace's name before the session name in the title bar, cut to 24 characters"
        }
        InterfaceElement::SessionName => "The active session's name in the title bar",
        InterfaceElement::WindowName => "The window's own name in the title bar, once the window is renamed",
        InterfaceElement::RemoteHost => {
            "Cloud and host name in the title bar for a session served by another computer or host"
        }
        InterfaceElement::SessionContext => {
            "The line a program sets with ngtermctl session context, saying what the session is about"
        }
        InterfaceElement::RecentSessions => "Title-bar button listing the window's recently used sessions",
        InterfaceElement::Scratch => "Title-bar button that shows and hides the session's scratch terminal",
        InterfaceElement::Split => "Title-bar button that splits the session, and hides or shows its split",
        InterfaceElement::OverlayToggle => {
            "Title-bar button that hides and shows the session's overlays, dimmed while it has none"
        }
        InterfaceElement::Dashboard => "Title-bar button that opens the dashboard of recently used sessions",
        InterfaceElement::QuickTerminal => "Title-bar button that opens the quick terminal",
        InterfaceElement::CustomCommands => "Title-bar button listing the custom commands from keymap.conf",
        InterfaceElement::Updates => "Title-bar button that appears while a new version is waiting to install",
        InterfaceElement::NewWorkspace => "Sidebar footer button that adds a workspace",
        InterfaceElement::NewSession => "Sidebar footer button that adds a session",
        InterfaceElement::FlaggedView => {
            "Sidebar footer button that switches between all sessions and the flagged ones"
        }
        InterfaceElement::FocusFilter => "Sidebar footer button that limits the sidebar to the focused workspaces",
        InterfaceElement::WorkspaceAddSession => {
            "The + on a workspace row on hover, which adds a session to that workspace"
        }
        InterfaceElement::WorkspaceIcons => "The icon before a workspace's name. Hiding it also hides the focus mark",
        InterfaceElement::SessionIcons => {
            "The icon before a session's name. Hiding it also hides the split, flag, remote and tint marks"
        }
        InterfaceElement::WorkspaceChevrons => "The fold triangle on workspace rows. Hiding it moves every row left",
        InterfaceElement::SessionProgress => "A thin bar under a session's name while its program reports progress",
    }
}
