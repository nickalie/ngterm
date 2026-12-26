//! General: Mouse (scroll speed, right-click paste, where links open, the workspace-row click) and Sessions (where new
//! sessions open and land, what names an unnamed session, the restore mode, the close confirmations, the flagged view
//! layout, the quick terminal's size, the global ghostty config) (upstream's `GeneralSettingsView`).

use ngterm_core::persist::RestoreMode;
use ngterm_core::persist::settings::{
    FlaggedViewLayout, LinkOpenMode, NewSessionDirectory, NewSessionPlacementSetting,
};
use ngterm_core::quick_metrics::SIZE_PERCENT_CHOICES;
use ngterm_core::settings_model::{GeneralChange, SettingsChange};

use super::Snapshot;
use super::form::{Action, Control, Item, Picker, Run, Section, SliderKey, picker, toggle};
use crate::folder_chooser::FolderRequest;

fn change(change: GeneralChange) -> SettingsChange {
    SettingsChange::General(change)
}

/// The page's sections.
#[must_use]
pub fn sections(snapshot: &Snapshot) -> Vec<Section> {
    vec![
        Section::new("Mouse", mouse(snapshot)),
        Section::new("Sessions", sessions(snapshot)),
        Section::new(
            "Updates",
            vec![
                toggle(
                    "settings-auto-update",
                    "Automatically download updates",
                    snapshot.settings.auto_update.unwrap_or(true),
                    |on| change(GeneralChange::AutoUpdate(on)),
                )
                .help("Download a new official release in the background, ready for Install Update"),
                Item::hint(
                    "settings-auto-update-hint",
                    "Official releases check at launch and every six hours. Choose Install Update when a download is ready.",
                ),
            ],
        ),
    ]
}

fn mouse(snapshot: &Snapshot) -> Vec<Item> {
    let settings = &snapshot.settings;
    vec![
        SliderKey::ScrollSpeed
            .item("Scroll speed", settings)
            .help("How far a mouse wheel or trackpad scroll moves the terminal. 3x is the default"),
        toggle(
            "settings-right-click-paste",
            "Right-click pastes",
            settings.right_click_paste.unwrap_or(true),
            |on| change(GeneralChange::RightClickPaste(on)),
        )
        .help("A right-click pastes the clipboard. Off, a right-click in the terminal does nothing"),
        picker(
            "settings-link-open-mode",
            "Open links in",
            &[
                ("Browser", LinkOpenMode::Browser),
                ("Session overlay", LinkOpenMode::Overlay),
                ("Session overlay at 95%", LinkOpenMode::Overlay95),
                ("Session overlay at 75%", LinkOpenMode::Overlay75),
                ("Session overlay at 50%", LinkOpenMode::Overlay50),
            ],
            &settings.effective_link_open_mode(),
            |mode| change(GeneralChange::LinkOpenMode(mode)),
        )
        .help(
            "Where a web link opens when you Ctrl-click it (Cmd-click on macOS): the browser, or an overlay over the \
             session",
        ),
        toggle(
            "settings-workspace-row-click-expands",
            "Click a workspace row to expand or collapse",
            settings.workspace_row_click_expands.unwrap_or(true),
            |on| change(GeneralChange::WorkspaceRowClickExpands(on)),
        )
        .help("Off leaves folding to the triangle, the row's icon and its right-click menu"),
    ]
}

fn sessions(snapshot: &Snapshot) -> Vec<Item> {
    let settings = &snapshot.settings;
    let mut items = vec![
        picker(
            "settings-new-session-directory",
            "New sessions open in",
            &[
                ("Home directory", NewSessionDirectory::Home),
                ("Current session's directory", NewSessionDirectory::CurrentSession),
                ("Custom directory", NewSessionDirectory::Custom),
            ],
            &settings.effective_new_session_directory(),
            |mode| change(GeneralChange::NewSessionDirectory(mode)),
        )
        .help("The directory a new session starts in: home, the current session's, or a folder you pick"),
    ];
    if settings.effective_new_session_directory() == NewSessionDirectory::Custom {
        items.push(custom_directory(snapshot));
    }
    items.push(
        toggle(
            "settings-session-name-from-title",
            "Name sessions after the terminal title",
            settings.session_name_from_terminal_title.unwrap_or(false),
            |on| change(GeneralChange::SessionNameFromTerminalTitle(on)),
        )
        .help("An unnamed session shows the title its program sets, else its directory"),
    );
    items.push(Item::hint(
        "settings-session-name-from-title-hint",
        "Otherwise an unnamed session is named after its directory.",
    ));
    items.push(
        picker(
            "settings-new-session-placement",
            "New sessions are added",
            &[
                ("At the end of the workspace", NewSessionPlacementSetting::End),
                ("After the current session", NewSessionPlacementSetting::AfterCurrent),
            ],
            &settings.effective_new_session_placement(),
            |placement| change(GeneralChange::NewSessionPlacement(placement)),
        )
        .help("Where New Session places the session in its workspace"),
    );
    items.extend(shell_profiles(snapshot));
    items.extend(restore_mode(snapshot));
    items.extend(close_and_layout(snapshot));
    items
}

/// Profiles are Windows-native; custom profiles remain visible on other platforms too.
fn shell_profiles(snapshot: &Snapshot) -> Vec<Item> {
    let settings = &snapshot.settings;
    let mut profiles = ngterm_core::shell_profiles::available(settings.shell_profiles.as_deref().unwrap_or_default());
    if let Some(selected) = &settings.default_shell_profile
        && !profiles.contains(selected)
    {
        profiles.push(selected.clone());
    }
    if !cfg!(windows) && profiles.is_empty() {
        return Vec::new();
    }
    let mut options = vec![("Config / system default", None)];
    options.extend(
        profiles
            .iter()
            .map(|profile| (profile.name.as_str(), Some(profile.clone()))),
    );
    let mut items = vec![
        picker(
            "settings-shell-profile",
            "Default shell",
            &options,
            &settings.default_shell_profile,
            |profile| change(GeneralChange::DefaultShellProfile(profile)),
        )
        .help("The shell a new session runs, unless you choose another one for it"),
        Item::hint(
            "settings-shell-profile-hint",
            "Applies to new sessions. Choose a shell for one session from the + menu.",
        ),
    ];
    if let Some(profile) = &settings.default_shell_profile {
        if !std::path::Path::new(&profile.executable).is_file() {
            items.push(Item::hint(
                "settings-shell-profile-missing",
                "This shell is no longer installed. Choose another profile.",
            ));
        } else if settings.effective_restore_mode() == RestoreMode::Live && profile.live_shell().is_none() {
            items.push(Item::hint(
                "settings-shell-profile-live",
                "This profile opens a fresh shell; Live sessions do not support its shell or startup arguments.",
            ));
        }
    }
    items
}

/// The `custom` mode's fixed directory, "Not set" for an unset or blank one, with Choose….
fn custom_directory(snapshot: &Snapshot) -> Item {
    let custom = custom_dir(snapshot);
    let start = snapshot.chooser_start(custom);
    Item::new(
        "settings-new-session-custom-dir",
        "",
        Control::Path {
            text: custom.unwrap_or("Not set").to_owned(),
            unset: custom.is_none(),
            buttons: vec![Action {
                id: "settings-new-session-choose",
                label: "Choose…",
                run: Run::Choose {
                    request: FolderRequest {
                        title: "Choose a directory for new sessions",
                        accept: "Choose",
                        start,
                        file: false,
                    },
                    change: |path| change(GeneralChange::NewSessionCustomDirectory(path)),
                },
            }],
        },
    )
}

/// The directory to show, treating an unset or blank one alike (upstream's `customDirectory`).
fn custom_dir(snapshot: &Snapshot) -> Option<&str> {
    snapshot
        .settings
        .new_session_custom_directory
        .as_deref()
        .filter(|dir| !dir.is_empty())
}

/// The restore mode, which applies after a restart, and under a refused `live` the reason.
fn restore_mode(snapshot: &Snapshot) -> Vec<Item> {
    let mode = snapshot.settings.effective_restore_mode();
    let modes: Vec<(&str, RestoreMode)> = [RestoreMode::None, RestoreMode::Rerun, RestoreMode::Live]
        .into_iter()
        .map(|mode| (mode.display_name(), mode))
        .collect();
    let mut items = vec![
        picker("settings-restore-mode", "Restore sessions", &modes, &mode, |mode| {
            change(GeneralChange::RestoreMode(mode))
        })
.help("What each pane comes back with at launch: a new shell, its last command started again, or the same program still running"),
        Item::hint(
            "settings-restore-restart-hint",
            "Changes apply after restarting ngterm.",
        ),
    ];
    if mode == RestoreMode::Live
        && let Some(reason) = &snapshot.live_unavailable
    {
        items.push(Item::hint("settings-restore-live-unavailable", reason.clone()));
    }
    items
}

fn close_and_layout(snapshot: &Snapshot) -> Vec<Item> {
    let settings = &snapshot.settings;
    vec![
        toggle(
            "settings-confirm-close-session",
            "Confirm before closing a session",
            settings.confirm_close_session.unwrap_or(false),
            |on| change(GeneralChange::ConfirmCloseSession(on)),
        )
.help("Ask first when a shortcut, the menu or a sidebar row closes a session. ngtermctl never asks"),
        toggle(
            "settings-confirm-quit",
            "Confirm before quitting",
            settings.confirm_quit.unwrap_or(true),
            |on| change(GeneralChange::ConfirmQuit(on)),
        )
.help("Ask before Quit closes ngterm. Don't ask again in that dialog turns this off"),
        toggle(
            "settings-close-grace-undo",
            "Allow undo after closing sessions and workspaces",
            settings.close_grace_undo_enabled.unwrap_or(true),
            |on| change(GeneralChange::CloseGraceUndo(on)),
        )
.help("Keep a closed session or workspace a few seconds so Reopen Closed Item brings it back. Off closes at once, still listed in Open Recent"),
        picker(
            "settings-flagged-view-layout",
            "Flagged view layout",
            &[
                ("Flat list", FlaggedViewLayout::Flat),
                ("Flat list, names only", FlaggedViewLayout::Plain),
                ("Workspace tree", FlaggedViewLayout::Tree),
            ],
            &settings.effective_flagged_view_layout(),
            |layout| change(GeneralChange::FlaggedViewLayout(layout)),
        )
.help("How the flagged view lists sessions in every window: with workspace names, names only, or as a workspace tree"),
        quick_terminal_size(snapshot),
        toggle(
            "settings-inherit-global-ghostty",
            "Use my global Ghostty config",
            settings.inherit_global_ghostty_config.unwrap_or(false),
            |on| change(GeneralChange::InheritGlobalGhosttyConfig(on)),
        )
.help("Load your standalone Ghostty settings in ngterm too"),
        Item::hint(
            "settings-inherit-global-ghostty-hint",
            "Also loads ~/.config/ghostty/config.",
        ),
    ]
}

/// The quick terminal's share of the screen; Default is the built-in size, not a percentage.
fn quick_terminal_size(snapshot: &Snapshot) -> Item {
    let sizes: Vec<(String, Option<i64>)> = std::iter::once(("Default".to_owned(), None))
        .chain(
            SIZE_PERCENT_CHOICES
                .iter()
                .map(|percent| (format!("{percent}% of screen"), Some(*percent))),
        )
        .collect();
    Item::new(
        "settings-quick-terminal-size",
        "Quick terminal size",
        Control::Picker(Picker::new(
            sizes,
            &snapshot.settings.effective_quick_terminal_size_percent(),
            |percent| change(GeneralChange::QuickTerminalSizePercent(percent)),
        )),
    )
    .help("The quick terminal's share of the screen. Default is 90% up to a comfortable maximum")
}
