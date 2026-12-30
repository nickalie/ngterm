//! Agent Status: each glyph's color and shape, the blocked sound, which keystroke clears a glyph, navigation (attention
//! steps and auto-follow), and a reset of the glyph settings (upstream's `AgentStatusSettingsView`).

use ngterm_core::model::{AgentStatus, StatusReset, StatusShape};
use ngterm_core::persist::AppSettings;
use ngterm_core::persist::settings::AutoFollowAttention;
use ngterm_core::settings_model::{AgentStatusChange, SettingsChange};

use super::form::{Action, Control, Item, Picker, Run, Section, picker, toggle};
use super::notifications::sound_picker;
use super::{GLYPH_STATUSES, Snapshot};
use crate::status_glyph::{self, Rgb};

fn change(change: AgentStatusChange) -> SettingsChange {
    SettingsChange::AgentStatus(change)
}

/// The edit a picked color makes for `status`'s glyph.
#[must_use]
pub fn color_change(status: AgentStatus, hex: String) -> SettingsChange {
    change(AgentStatusChange::Color { status, hex: Some(hex) })
}

/// The page's sections.
#[must_use]
pub fn sections(snapshot: &Snapshot) -> Vec<Section> {
    let settings = &snapshot.settings;
    vec![
        Section::new(
            "Colors and Shapes",
            GLYPH_STATUSES
                .into_iter()
                .map(|status| glyph_row(settings, status))
                .collect(),
        ),
        Section::new(
            "Sound",
            vec![
                sound_picker(
                    "settings-status-blocked-sound",
                    "Blocked sound",
                    settings.blocked_status_sound_name.as_ref(),
                    |name| change(AgentStatusChange::BlockedSound(name)),
                )
                .help("The sound played when a session becomes blocked, unless its status call names its own"),
            ],
        ),
        Section::new("Typing", vec![status_reset(settings)]),
        Section::new("Navigation", navigation(settings)),
        Section::untitled(vec![Item::new(
            "settings-status-reset",
            "",
            Control::Button(Action {
                id: "settings-status-reset",
                label: "Reset to defaults",
                run: Run::Change(change(AgentStatusChange::Reset)),
            }),
        )]),
    ]
}

/// One status's row, labelled with the status: its color well and its shape picker, both derived from the one status
/// so a row cannot label one status while driving another's setting.
fn glyph_row(settings: &AppSettings, status: AgentStatus) -> Item {
    let rgb = glyph_rgb(settings, status);
    let shape = settings.effective_status_shape(status).unwrap_or(StatusShape::Circle);
    let shapes = StatusShape::ALL
        .into_iter()
        .map(|shape| (shape.display_name().to_owned(), shape))
        .collect();
    let mut picker = Picker::new(shapes, &shape, move |shape| {
        change(AgentStatusChange::Shape { status, shape })
    });
    picker.shapes = Some(rgb);
    Item::new(
        format!("settings-status-shape-{}", status.wire_name()),
        title_case(status.wire_name()),
        Control::Glyph { status, shape: picker },
    )
    .help(match status {
        AgentStatus::Blocked => "Color and shape of the glyph on a session whose agent waits for you",
        AgentStatus::Completed => "Color and shape of the glyph on a session whose agent finished",
        AgentStatus::Active => "Color and shape of the glyph on a session whose agent is working",
        AgentStatus::Idle => "Color and shape of the glyph on a session with no agent at work",
    })
}

/// The element id of `status`'s color well.
#[must_use]
pub fn well_id(status: AgentStatus) -> String {
    format!("settings-status-{}", status.wire_name())
}

/// A name with its first letter upper-cased: `Active`, `Diamond`.
#[must_use]
pub fn title_case(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The glyph's tint: the configured color, else the status's default.
#[must_use]
pub fn glyph_rgb(settings: &AppSettings, status: AgentStatus) -> Rgb {
    settings
        .status_color_hex(status)
        .and_then(status_glyph::parse_hex)
        .or_else(|| status_glyph::default_rgb(status))
        .unwrap_or((0.0, 0.0, 0.0))
}

fn status_reset(settings: &AppSettings) -> Item {
    picker(
        "settings-status-clear",
        "Status reset",
        &[
            ("On first key", StatusReset::FirstKey),
            ("On Enter", StatusReset::Enter),
            ("Disabled", StatusReset::Never),
        ],
        &settings.effective_status_reset(),
        |reset| change(AgentStatusChange::StatusReset(reset)),
    )
    .help("Which keystroke clears a blocked or completed glyph: the first key, Enter, or none")
}

/// The attention-navigation toggles, then auto-follow.
fn navigation(settings: &AppSettings) -> Vec<Item> {
    let follow = settings.effective_auto_follow_attention();
    vec![
        toggle(
            "settings-attention-includes-active",
            "Attention navigation includes active sessions",
            settings.attention_includes_active.unwrap_or(false),
            |on| change(AgentStatusChange::AttentionIncludesActive(on)),
        )
        .help("Next and Previous Attention also stop on sessions whose agent is still working"),
        toggle(
            "settings-attention-across-windows",
            "Attention navigation crosses windows",
            settings.attention_navigation_across_windows.unwrap_or(false),
            |on| change(AgentStatusChange::AttentionNavigationAcrossWindows(on)),
        )
        .help("Next and Previous Attention walk every open window, raising the one they land in"),
        picker(
            "settings-auto-follow",
            "Auto-follow blocked sessions",
            &[
                ("Disabled", AutoFollowAttention::Off),
                ("5 sec idle", AutoFollowAttention::S5),
                ("10 sec idle", AutoFollowAttention::S10),
                ("30 sec idle", AutoFollowAttention::S30),
                ("60 sec idle", AutoFollowAttention::S60),
                ("5 min idle", AutoFollowAttention::M5),
            ],
            &follow,
            |follow| change(AgentStatusChange::AutoFollow(follow)),
        )
        .help("Select the oldest blocked session after you stop typing and clicking for this long"),
        toggle(
            "settings-auto-follow-stay-active",
            "Auto-follow away from a running session",
            !settings.auto_follow_stay_on_active.unwrap_or(false),
            |away| change(AgentStatusChange::AutoFollowAwayFromRunning(away)),
        )
        .help("Off keeps the selection while the current session's agent is still working")
        .enabled(follow != AutoFollowAttention::Off),
    ]
}
