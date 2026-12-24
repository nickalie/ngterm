//! The app model, ported from upstream's `agtermCore`: a [`WindowLibrary`] of windows, each open one an
//! [`AppStore`] holding [`Workspace`]s of [`Session`]s, each with a primary pane and an optional split pane.
//!
//! The model is plain data on the main thread. A mutation records the events and snapshot writes it implies in its
//! store's [`Outbox`]; the library drains them for the event ring and persistence.

mod ask;
mod ask_form;
mod background;
mod catalog_page;
mod catalog_rows;
mod checked_close;
mod command_marks;
mod companion_promotion;
mod companions;
mod duplicate;
mod flagged_order;
mod focus;
mod foreground_sample;
mod html_overlay;
mod messages;
pub mod naming;
mod navigation;
mod navigation_history;
mod outbox;
mod overlay;
mod overlay_points;
mod overlay_visibility;
mod page_snapshot;
pub mod pane;
mod pane_focus;
mod pane_overlay;
mod panes;
mod pending_close;
mod preserve_selection;
pub mod progress;
mod recency;
mod recent_closed;
mod remote_companions;
mod remote_overlay;
mod remote_presentation;
mod remote_windows;
mod restore;
mod root;
mod saved_remote_rows;
mod search;
mod session;
mod session_info;
mod session_moves;
mod shutdown_rows;
mod sidebar_search;
mod snapshot;
mod status;
mod store;
mod tint;
mod window_library;
mod workspace;

#[cfg(test)]
mod tests;

pub use ask::{
    AskAlignment, AskAnchor, AskNavigation, AskStyle, EndedAsk, MAX_ASK_BUTTONS, MAX_ASK_MESSAGE_LINES, PendingAsk,
    SessionAsk,
};
pub use ask_form::{AskChoiceForm, AskDraft, AskForm, AskInputForm, AskInputMode, MAX_ASK_CHOICES};
pub use background::{
    BackdropWashRegion, BackgroundWatermark, PaneBackgrounds, WatermarkFit, WatermarkKind, WatermarkPosition,
};
pub use catalog_rows::{CatalogRowCommands, CatalogRowContext, catalog_pane_attachable};
pub use checked_close::{CheckedClose, CheckedCloseRefusal};
pub use command_marks::{CommandMark, CommandMarks};
pub(crate) use command_marks::{MarksAt, PromptShell};
pub use companion_promotion::{CompanionPromotion, CompanionPromotionRefusal};
pub use companions::{
    CompanionOptions, CompanionRefusal, CompanionState, ConvertRefusal, PageCompanionOptions, PrimaryPaneExit,
    RESPAWN_MINIMUM_UPTIME, SessionContent,
};
pub use duplicate::{CompanionCopy, PaneCopy};
pub use flagged_order::FlaggedOrderPlacement;
pub use focus::FocusMode;
pub use html_overlay::{
    HtmlOverlayCommandFailure, HtmlOverlayOpenFailure, HtmlPageSlot, TextChangesFailure, TextExpandFailure,
    TextLogFollowFailure, TextSearchFailure, TextWrapFailure,
};
pub use navigation::{NewSessionPlacement, SessionNavigation, WorkspaceNavigation, stops_attention_navigation};
pub(crate) use outbox::next_emission;
pub use outbox::{EventPayload, ModelEvent, Outbox, RecentClosedChange, SaveRequest, WatermarkRemoval};
pub use overlay::{HudOpening, HudState, OverlayPane, OverlayProgram, OverlaySlot};
pub use overlay_points::{
    MAX_SHARE, OverlayPointResizeFailure, OverlayPointSize, OverlaySize, POINTS_HUD, POINTS_NOT_FLOATING,
    POINTS_REMOTE, PanelSizing, content_size, panel_size,
};
pub use overlay_visibility::{OVERLAY_HIDDEN, OverlayVisibilityFailure, OverlayVisibilityMode, VisibleCover};
pub use pane::{PaneLaunch, PaneRestore, SplitAxis, SplitLayout, StatusPane, SurfaceSlot};
pub use pane_overlay::{PaneOverlay, PaneOverlayOpenFailure, PaneOverlaySlot, PaneOverlays};
pub use panes::SwapRefusal;
pub use pending_close::{
    PENDING_CLOSE_GRACE, PendingCloseKind, PendingCloseMember, PendingCloseSummary, PendingCloseTimer,
};
pub use recency::{RECENCY_LIMIT, RecencyStack};
pub use recent_closed::{RecentClosedReopen, RecentClosedRestore};
pub use remote_companions::{RemoteCompanionPlace, ReplicaPageRefusal, ReplicaPageRoot, ReplicaPageSeed};
pub(crate) use remote_companions::{SavedOrigin, mark_saved_rows, origin_id};
pub(crate) use remote_overlay::HandedOn;
pub use remote_overlay::{RemoteOverlayChange, RemoteOverlayOutcome, RemoteOverlaySlot, RemoteOverlays, RemotePage};
pub use remote_presentation::{RemoteBinding, RemoteConnection, RemoteOrigin, RemotePresentationState};
pub use remote_windows::{CatalogBinding, RemoteSource};
pub use search::{SearchFollowUp, SearchReport, SearchState};
pub use session::{
    AgentIndicator, AgentStatus, CONTEXT_BYTE_LIMIT, CatalogScratchMark, PaneAddress, Session, SessionSeed,
    validate_context,
};
pub use session_moves::{CompanionMoveRefusal, MoveTree, RowHost};
pub use shutdown_rows::{ProgramEnd, SHUTDOWN_LIMIT};
pub use sidebar_search::{SearchHit, SidebarSearch, match_range};
pub use status::{
    STANDARD_SOUND_NAMES, StatusKeystroke, StatusReset, StatusShape, StatusWriteResult, is_known_sound,
    is_valid_color_hex,
};
pub use store::{
    AppStore, FocusFilter, NewSession, SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN, SessionLocation,
    SidebarState, WorkspaceOptions, WorkspaceStep, attention_order, clamp_sidebar_width,
};
pub use tint::{SidebarTint, TintChoice, TintColor, TintPart, TintParts, TintUpdate, TintValue};
pub use window_library::{LibraryEffects, WindowEvent, WindowInfo, WindowLibrary};
pub use workspace::{ROOT_LABEL, ROOT_REFUSAL, ROOT_TARGET, ReorderDirection, SidebarMode, Workspace};
