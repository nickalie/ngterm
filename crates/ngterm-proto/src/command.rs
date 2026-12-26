//! Control command names: the `cmd` field of a request.
//!
//! A [`Command`] is two-level: a [`Group`] (the first dotted component of the wire name) and, unless the group's
//! only command is the bare group name (`tree`, `dashboard`, `notify`, `version`), the group's own enum. Wire names
//! come from the `strum` derives on the group enums, so parsing is a match on the group followed by the group
//! enum's derived parser.

use std::fmt;
use std::str::FromStr;

use serde_with::{DeserializeFromStr, SerializeDisplay};
use strum::IntoEnumIterator;

/// The first dotted component of a command's wire name. Each group routes to one handler.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, strum::EnumString, strum::IntoStaticStr, strum::Display, strum::EnumIter,
)]
#[strum(serialize_all = "lowercase")]
pub enum Group {
    Ask,
    Browser,
    Config,
    Dashboard,
    Debug,
    Events,
    Font,
    Hooks,
    Keymap,
    Msg,
    Notify,
    Pick,
    Quick,
    Recent,
    Restore,
    Session,
    Sidebar,
    Surface,
    Theme,
    Tree,
    Version,
    Window,
    Workspace,
    Live,
    Catalog,
    Agent,
    Update,
    Question,
    Remote,
}

/// Declares one group's command enum, each variant with its full dotted wire name.
macro_rules! group_commands {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::EnumString, strum::IntoStaticStr, strum::EnumIter)]
        pub enum $name {
            $(
                #[strum(serialize = $wire)]
                $variant,
            )+
        }
    };
}

group_commands!(
    /// `ask.*`: the modal question dialog.
    AskCmd { Open = "ask.open", Agent = "ask.agent", Result = "ask.result", Cancel = "ask.cancel" }
);

group_commands!(
    /// `browser.*`: the overlay browser profile, where clicked links open, and opening an address for a session.
    BrowserCmd { Clear = "browser.clear", Links = "browser.links", Open = "browser.open" }
);

group_commands!(
    /// `config.*`: the ngterm-scoped ghostty config.
    ConfigCmd { Reload = "config.reload" }
);

group_commands!(
    /// `debug.*`: UI-test-only seams, exempt from the suite.
    DebugCmd { Appearance = "debug.appearance" }
);

group_commands!(
    /// `events.*`: the app-run event ring.
    EventsCmd { Read = "events.read" }
);

group_commands!(
    /// `font.*`: the terminal font size.
    FontCmd { Inc = "font.inc", Dec = "font.dec", Reset = "font.reset" }
);

group_commands!(
    /// `hooks.*`: event hooks from `hooks.conf`.
    HooksCmd { Reload = "hooks.reload", List = "hooks.list" }
);

group_commands!(
    /// `keymap.*`: the key bindings from `keymap.conf`.
    KeymapCmd { Reload = "keymap.reload", List = "keymap.list", Run = "keymap.run" }
);

group_commands!(
    /// `msg.*`: pane mailboxes.
    MsgCmd { Send = "msg.send", Read = "msg.read", Ack = "msg.ack" }
);

group_commands!(
    /// `pick.*`: the fuzzy picker.
    PickCmd { Open = "pick.open", Result = "pick.result", Cancel = "pick.cancel" }
);

group_commands!(
    /// `quick` and `quick.*`: the quick (scratch) terminal. `quick` itself shows, hides or toggles it.
    QuickCmd { Visibility = "quick", Type = "quick.type", Text = "quick.text" }
);

group_commands!(
    /// `recent.*`: recently closed sessions and workspaces (File > Open Recent).
    RecentCmd { List = "recent.list", Open = "recent.open", Clear = "recent.clear" }
);

group_commands!(
    /// `restore.*`: the restore-mode policy and command capture.
    RestoreCmd { Clear = "restore.clear", Capture = "restore.capture", Mode = "restore.mode" }
);

group_commands!(
    /// `session.*`: sessions, their panes, overlays and HUDs.
    SessionCmd {
        New = "session.new",
        Duplicate = "session.duplicate",
        Close = "session.close",
        CloseChecked = "session.close.checked",
        Terminate = "session.terminate",
        Undo = "session.undo",
        Select = "session.select",
        Go = "session.go",
        Rename = "session.rename",
        Reveal = "session.reveal",
        Move = "session.move",
        Type = "session.type",
        Status = "session.status",
        Flag = "session.flag",
        Context = "session.context",
        Info = "session.info",
        Progress = "session.progress",
        Tint = "session.tint",
        Seen = "session.seen",
        Restore = "session.restore",
        Collapse = "session.collapse",
        CompanionNew = "session.companion.new",
        // a session on another host, attached here: its own command, so an older app refuses it
        RemoteNew = "session.remote.new",
        CompanionPage = "session.companion.page",
        // a top-level page session: its own command, so an older app refuses it
        Page = "session.page",
        CompanionDuplicate = "session.companion.duplicate",
        CompanionConvert = "session.companion.convert",
        CompanionMove = "session.companion.move",
        CompanionPromote = "session.companion.promote",
        // a viewer asking for one attachment of a page companion: a single-use token for `session.overlay.page.serve`
        // plus what the page shows
        CompanionPageAttach = "session.companion.page.attach",
        Expand = "session.expand",
        Restart = "session.restart",
        Background = "session.background",
        Split = "session.split",
        SplitClose = "session.split.close",
        Swap = "session.swap",
        Lead = "session.lead",
        Scratch = "session.scratch",
        Focus = "session.focus",
        Resize = "session.resize",
        Copy = "session.copy",
        Paste = "session.paste",
        PasteText = "session.paste.text",
        SelectAll = "session.selectall",
        Text = "session.text",
        Search = "session.search",
        OverlayOpen = "session.overlay.open",
        OverlayClose = "session.overlay.close",
        OverlayResize = "session.overlay.resize",
        OverlayReload = "session.overlay.reload",
        OverlayNavigate = "session.overlay.navigate",
        OverlayResult = "session.overlay.result",
        OverlaySubmit = "session.overlay.submit",
        OverlayCopy = "session.overlay.copy",
        OverlayText = "session.overlay.text",
        OverlayHide = "session.overlay.hide",
        OverlayShow = "session.overlay.show",
        OverlayToggle = "session.overlay.toggle",
        OverlayFollow = "session.overlay.follow",
        OverlaySearch = "session.overlay.search",
        OverlayChanges = "session.overlay.changes",
        OverlayFiles = "session.overlay.files",
        OverlayWrap = "session.overlay.wrap",
        OverlayExpand = "session.overlay.expand",
        OverlayJobRun = "session.overlay.job.run",
        OverlayPageServe = "session.overlay.page.serve",
        HudOpen = "session.hud.open",
        HudUpdate = "session.hud.update",
        HudClose = "session.hud.close",
        // the HUD panel's painted text, which `session.overlay.text` refuses as upstream does
        HudText = "session.hud.text",
        // a remote window's rows: hidden here, left running on its server, and shown again
        Detach = "session.detach",
        Reattach = "session.reattach",
    }
);

group_commands!(
    /// `sidebar` and `sidebar.*`. `sidebar` itself shows, hides or toggles the sidebar.
    SidebarCmd {
        Visibility = "sidebar",
        Mode = "sidebar.mode",
        FlaggedLayout = "sidebar.flagged-layout",
        Density = "sidebar.density",
        WorkspaceWeight = "sidebar.workspace-weight",
        Expand = "sidebar.expand",
        Collapse = "sidebar.collapse",
        Width = "sidebar.width",
    }
);

group_commands!(
    /// `surface.*`: the addressed terminal surface.
    SurfaceCmd { Zoom = "surface.zoom", Cursor = "surface.cursor" }
);

group_commands!(
    /// `theme.*`: the terminal theme.
    ThemeCmd { Set = "theme.set", List = "theme.list" }
);

group_commands!(
    /// `window.*`: app windows.
    WindowCmd {
        New = "window.new",
        List = "window.list",
        Select = "window.select",
        Go = "window.go",
        Close = "window.close",
        Rename = "window.rename",
        Delete = "window.delete",
        Resize = "window.resize",
        Move = "window.move",
        Zoom = "window.zoom",
        Fullscreen = "window.fullscreen",
        Minimize = "window.minimize",
        RemoteOpen = "window.remote.open",
        RemoteDismiss = "window.remote.dismiss",
    }
);

group_commands!(
    /// `workspace.*`: workspaces in the sidebar tree.
    WorkspaceCmd {
        New = "workspace.new",
        Rename = "workspace.rename",
        Delete = "workspace.delete",
        Select = "workspace.select",
        Go = "workspace.go",
        Move = "workspace.move",
        Focus = "workspace.focus",
        Filter = "workspace.filter",
        Collapse = "workspace.collapse",
        Expand = "workspace.expand",
        Flag = "workspace.flag",
        Tint = "workspace.tint",
        Detach = "workspace.detach",
        Reattach = "workspace.reattach",
    }
);

group_commands!(
    /// `live.*`: live-session daemons (upstream's `zmx.*`, renamed: conformance/docs/rust-build.md).
    LiveCmd {
        List = "live.list",
        Prune = "live.prune",
        Kill = "live.kill",
        // `live.kill` pinned to a pane token: its own verb, so an app predating the pin refuses it as unknown
        KillPane = "live.kill.pane",
        Reset = "live.reset",
        Tree = "live.tree",
        Attach = "live.attach",
        AttachGroup = "live.attach.group",
        Present = "live.present",
        Screen = "live.screen",
    }
);

group_commands!(
    /// `catalog.*`: the headless server's catalog stream and its operation receipts.
    CatalogCmd { Subscribe = "catalog.subscribe", Op = "catalog.op" }
);

group_commands!(
    /// `update.*`: the app's update check.
    UpdateCmd { Check = "update.check" }
);

group_commands!(
    /// `question.*`: an agent's question held for a phone.
    QuestionCmd { Answer = "question.answer", Presence = "question.presence" }
);

group_commands!(
    /// `remote.*`: the machines `remotes.conf` names.
    RemoteCmd { List = "remote.list" }
);

group_commands!(
    /// `agent.*` (Rust-only): the per-pane agent record the agent-status hooks fill, which the Android chat view reads.
    AgentCmd { Report = "agent.report", Get = "agent.get", Locate = "agent.locate", Answered = "agent.answered", Interrupted = "agent.interrupted" }
);

/// A control command. Groups with a single command named after the group (`tree`, `dashboard`, `notify`,
/// `version`) are unit variants; every other group carries its own enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, SerializeDisplay, DeserializeFromStr)]
pub enum Command {
    Ask(AskCmd),
    Browser(BrowserCmd),
    Config(ConfigCmd),
    Dashboard,
    Debug(DebugCmd),
    Events(EventsCmd),
    Font(FontCmd),
    Hooks(HooksCmd),
    Keymap(KeymapCmd),
    Msg(MsgCmd),
    Notify,
    Pick(PickCmd),
    Quick(QuickCmd),
    Recent(RecentCmd),
    Restore(RestoreCmd),
    Session(SessionCmd),
    Sidebar(SidebarCmd),
    Surface(SurfaceCmd),
    Theme(ThemeCmd),
    Tree,
    Version,
    Window(WindowCmd),
    Workspace(WorkspaceCmd),
    Live(LiveCmd),
    Catalog(CatalogCmd),
    Agent(AgentCmd),
    Update(UpdateCmd),
    Question(QuestionCmd),
    Remote(RemoteCmd),
}

impl Command {
    /// The dotted wire name, e.g. `session.overlay.open`.
    #[must_use]
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Ask(c) => c.into(),
            Self::Browser(c) => c.into(),
            Self::Config(c) => c.into(),
            Self::Dashboard => "dashboard",
            Self::Debug(c) => c.into(),
            Self::Events(c) => c.into(),
            Self::Font(c) => c.into(),
            Self::Hooks(c) => c.into(),
            Self::Keymap(c) => c.into(),
            Self::Msg(c) => c.into(),
            Self::Notify => "notify",
            Self::Pick(c) => c.into(),
            Self::Quick(c) => c.into(),
            Self::Recent(c) => c.into(),
            Self::Restore(c) => c.into(),
            Self::Session(c) => c.into(),
            Self::Sidebar(c) => c.into(),
            Self::Surface(c) => c.into(),
            Self::Theme(c) => c.into(),
            Self::Tree => "tree",
            Self::Version => "version",
            Self::Window(c) => c.into(),
            Self::Workspace(c) => c.into(),
            Self::Live(c) => c.into(),
            Self::Catalog(c) => c.into(),
            Self::Agent(c) => c.into(),
            Self::Update(c) => c.into(),
            Self::Question(c) => c.into(),
            Self::Remote(c) => c.into(),
        }
    }

    /// The group this command routes through.
    #[must_use]
    pub fn group(self) -> Group {
        match self {
            Self::Ask(_) => Group::Ask,
            Self::Browser(_) => Group::Browser,
            Self::Config(_) => Group::Config,
            Self::Dashboard => Group::Dashboard,
            Self::Debug(_) => Group::Debug,
            Self::Events(_) => Group::Events,
            Self::Font(_) => Group::Font,
            Self::Hooks(_) => Group::Hooks,
            Self::Keymap(_) => Group::Keymap,
            Self::Msg(_) => Group::Msg,
            Self::Notify => Group::Notify,
            Self::Pick(_) => Group::Pick,
            Self::Quick(_) => Group::Quick,
            Self::Recent(_) => Group::Recent,
            Self::Restore(_) => Group::Restore,
            Self::Session(_) => Group::Session,
            Self::Sidebar(_) => Group::Sidebar,
            Self::Surface(_) => Group::Surface,
            Self::Theme(_) => Group::Theme,
            Self::Tree => Group::Tree,
            Self::Version => Group::Version,
            Self::Window(_) => Group::Window,
            Self::Workspace(_) => Group::Workspace,
            Self::Live(_) => Group::Live,
            Self::Catalog(_) => Group::Catalog,
            Self::Agent(_) => Group::Agent,
            Self::Update(_) => Group::Update,
            Self::Question(_) => Group::Question,
            Self::Remote(_) => Group::Remote,
        }
    }

    /// Every command, group by group.
    #[must_use]
    pub fn all() -> Vec<Self> {
        let mut all = vec![Self::Dashboard, Self::Notify, Self::Tree, Self::Version];
        all.extend(AskCmd::iter().map(Self::Ask));
        all.extend(BrowserCmd::iter().map(Self::Browser));
        all.extend(ConfigCmd::iter().map(Self::Config));
        all.extend(DebugCmd::iter().map(Self::Debug));
        all.extend(EventsCmd::iter().map(Self::Events));
        all.extend(FontCmd::iter().map(Self::Font));
        all.extend(HooksCmd::iter().map(Self::Hooks));
        all.extend(KeymapCmd::iter().map(Self::Keymap));
        all.extend(MsgCmd::iter().map(Self::Msg));
        all.extend(PickCmd::iter().map(Self::Pick));
        all.extend(QuickCmd::iter().map(Self::Quick));
        all.extend(RecentCmd::iter().map(Self::Recent));
        all.extend(RestoreCmd::iter().map(Self::Restore));
        all.extend(SessionCmd::iter().map(Self::Session));
        all.extend(SidebarCmd::iter().map(Self::Sidebar));
        all.extend(SurfaceCmd::iter().map(Self::Surface));
        all.extend(ThemeCmd::iter().map(Self::Theme));
        all.extend(WindowCmd::iter().map(Self::Window));
        all.extend(WorkspaceCmd::iter().map(Self::Workspace));
        all.extend(LiveCmd::iter().map(Self::Live));
        all.extend(CatalogCmd::iter().map(Self::Catalog));
        all.extend(AgentCmd::iter().map(Self::Agent));
        all.extend(UpdateCmd::iter().map(Self::Update));
        all.extend(QuestionCmd::iter().map(Self::Question));
        all.extend(RemoteCmd::iter().map(Self::Remote));
        all
    }
}

/// Wire names of the commands this build serves beyond upstream's protocol: its Rust-only extensions
/// (`conformance/docs/rust-build.md` > Rust-only extensions). The conformance catalog is generated from upstream and
/// never lists them, so the catalog tests hold [`Command::all`] to the catalog plus this list
/// (`rust_only::check_rust_only`, built for tests only).
pub const RUST_ONLY_COMMANDS: &[&str] = &[
    "agent.report",
    "agent.get",
    "agent.locate",
    "agent.answered",
    "agent.interrupted",
    "session.hud.text",
    "browser.open",
];

/// `ngtermctl` subcommand paths (`"live tree"`, as the catalog's `cli` keys them) beyond upstream's `agtermctl`: the
/// CLI side of [`RUST_ONLY_COMMANDS`], held to the catalog the same way.
pub const RUST_ONLY_CLI: &[&str] = &[
    "agent hook",
    "agent answered",
    "agent interrupted",
    "agent chat",
    "agent commands",
    "agent mail",
    "agent options",
    "agent rerun",
    "agent upload",
    "agent-question",
    "browser open",
    "phone redeem",
    "phone upgrade",
];

/// A unit command matches only its bare group name, never a dotted name under it.
fn unit(name: &str, group: Group, command: Command) -> Option<Command> {
    (name == <&'static str>::from(group)).then_some(command)
}

impl FromStr for Command {
    type Err = UnknownCommand;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let prefix = name.split_once('.').map_or(name, |(group, _)| group);
        let group = Group::from_str(prefix).map_err(|_| UnknownCommand(name.to_owned()))?;
        let command = match group {
            Group::Ask => AskCmd::from_str(name).ok().map(Self::Ask),
            Group::Browser => BrowserCmd::from_str(name).ok().map(Self::Browser),
            Group::Config => ConfigCmd::from_str(name).ok().map(Self::Config),
            Group::Dashboard => unit(name, group, Self::Dashboard),
            Group::Debug => DebugCmd::from_str(name).ok().map(Self::Debug),
            Group::Events => EventsCmd::from_str(name).ok().map(Self::Events),
            Group::Font => FontCmd::from_str(name).ok().map(Self::Font),
            Group::Hooks => HooksCmd::from_str(name).ok().map(Self::Hooks),
            Group::Keymap => KeymapCmd::from_str(name).ok().map(Self::Keymap),
            Group::Msg => MsgCmd::from_str(name).ok().map(Self::Msg),
            Group::Notify => unit(name, group, Self::Notify),
            Group::Pick => PickCmd::from_str(name).ok().map(Self::Pick),
            Group::Quick => QuickCmd::from_str(name).ok().map(Self::Quick),
            Group::Recent => RecentCmd::from_str(name).ok().map(Self::Recent),
            Group::Restore => RestoreCmd::from_str(name).ok().map(Self::Restore),
            Group::Session => SessionCmd::from_str(name).ok().map(Self::Session),
            Group::Sidebar => SidebarCmd::from_str(name).ok().map(Self::Sidebar),
            Group::Surface => SurfaceCmd::from_str(name).ok().map(Self::Surface),
            Group::Theme => ThemeCmd::from_str(name).ok().map(Self::Theme),
            Group::Tree => unit(name, group, Self::Tree),
            Group::Version => unit(name, group, Self::Version),
            Group::Window => WindowCmd::from_str(name).ok().map(Self::Window),
            Group::Workspace => WorkspaceCmd::from_str(name).ok().map(Self::Workspace),
            Group::Live => LiveCmd::from_str(name).ok().map(Self::Live),
            Group::Catalog => CatalogCmd::from_str(name).ok().map(Self::Catalog),
            Group::Agent => AgentCmd::from_str(name).ok().map(Self::Agent),
            Group::Update => UpdateCmd::from_str(name).ok().map(Self::Update),
            Group::Question => QuestionCmd::from_str(name).ok().map(Self::Question),
            Group::Remote => RemoteCmd::from_str(name).ok().map(Self::Remote),
        };
        command.ok_or_else(|| UnknownCommand(name.to_owned()))
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wire_name())
    }
}

/// A `cmd` that names no command. A request carrying one fails to decode as a whole.
///
/// The text is the context Foundation's `JSONDecoder` gives a `String`-backed enum it cannot initialize (upstream's
/// `Command` in `agtermCore/Sources/agtermCore/ControlProtocol.swift`), so a refused request names its `cmd` as
/// upstream's does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCommand(pub String);

impl fmt::Display for UnknownCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cannot initialize Command from invalid String value {}", self.0)
    }
}

impl std::error::Error for UnknownCommand {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_shape_of_wire_name() {
        assert_eq!("tree".parse(), Ok(Command::Tree));
        assert_eq!("quick".parse(), Ok(Command::Quick(QuickCmd::Visibility)));
        assert_eq!("quick.type".parse(), Ok(Command::Quick(QuickCmd::Type)));
        assert_eq!(
            "session.split.close".parse(),
            Ok(Command::Session(SessionCmd::SplitClose))
        );
        assert_eq!(
            "session.overlay.job.run".parse(),
            Ok(Command::Session(SessionCmd::OverlayJobRun))
        );
        assert_eq!(
            "session.overlay.page.serve".parse(),
            Ok(Command::Session(SessionCmd::OverlayPageServe))
        );
        assert_eq!("recent.open".parse(), Ok(Command::Recent(RecentCmd::Open)));
        assert_eq!(
            "sidebar.flagged-layout".parse(),
            Ok(Command::Sidebar(SidebarCmd::FlaggedLayout))
        );
        assert_eq!(
            "session.companion.page.attach".parse(),
            Ok(Command::Session(SessionCmd::CompanionPageAttach))
        );
        assert_eq!("workspace.tint".parse(), Ok(Command::Workspace(WorkspaceCmd::Tint)));
        assert_eq!("agent.report".parse(), Ok(Command::Agent(AgentCmd::Report)));
        assert_eq!("agent.get".parse(), Ok(Command::Agent(AgentCmd::Get)));
        assert_eq!("agent.locate".parse(), Ok(Command::Agent(AgentCmd::Locate)));
        assert_eq!("agent.answered".parse(), Ok(Command::Agent(AgentCmd::Answered)));
    }

    #[test]
    fn parses_the_v042_wire_names() {
        assert_eq!("session.page".parse(), Ok(Command::Session(SessionCmd::Page)));
        assert_eq!(
            "window.remote.dismiss".parse(),
            Ok(Command::Window(WindowCmd::RemoteDismiss))
        );
        assert_eq!("catalog.op".parse(), Ok(Command::Catalog(CatalogCmd::Op)));
    }

    #[test]
    fn parses_the_v045_wire_names() {
        assert_eq!(
            "session.paste.text".parse(),
            Ok(Command::Session(SessionCmd::PasteText))
        );
        assert_eq!(
            "session.companion.promote".parse(),
            Ok(Command::Session(SessionCmd::CompanionPromote))
        );
        assert_eq!("live.kill.pane".parse(), Ok(Command::Live(LiveCmd::KillPane)));
        assert_eq!("update.check".parse(), Ok(Command::Update(UpdateCmd::Check)));
        assert!("update".parse::<Command>().is_err());
    }

    #[test]
    fn parses_the_v047_wire_names() {
        for (name, command) in [
            ("session.close.checked", Command::Session(SessionCmd::CloseChecked)),
            ("session.progress", Command::Session(SessionCmd::Progress)),
            (
                "sidebar.workspace-weight",
                Command::Sidebar(SidebarCmd::WorkspaceWeight),
            ),
            ("ask.agent", Command::Ask(AskCmd::Agent)),
            ("remote.list", Command::Remote(RemoteCmd::List)),
            ("question.answer", Command::Question(QuestionCmd::Answer)),
            ("question.presence", Command::Question(QuestionCmd::Presence)),
        ] {
            assert_eq!(name.parse(), Ok(command));
        }
        for group in ["question", "remote"] {
            assert!(group.parse::<Command>().is_err(), "{group}");
        }
    }

    #[test]
    fn refuses_names_outside_the_protocol() {
        for name in [
            "",
            "session",
            "tree.changed",
            "version.",
            "Session.new",
            "session.new ",
            "nope.list",
            ".",
        ] {
            assert_eq!(
                name.parse::<Command>(),
                Err(UnknownCommand(name.to_owned())),
                "{name:?}"
            );
        }
        assert_eq!(
            UnknownCommand("nope.list".to_owned()).to_string(),
            "Cannot initialize Command from invalid String value nope.list"
        );
    }

    #[test]
    fn every_command_round_trips_through_its_wire_name() {
        let all = Command::all();
        assert_eq!(all.len(), 170);
        for command in all {
            assert_eq!(command.wire_name().parse(), Ok(command));
            assert_eq!(
                command.wire_name().split('.').next(),
                Some(<&str>::from(command.group()))
            );
        }
    }

    #[test]
    fn has_twenty_nine_groups() {
        assert_eq!(Group::iter().count(), 29);
    }

    #[test]
    fn serializes_as_the_wire_string() {
        let json = serde_json::to_string(&Command::Session(SessionCmd::SelectAll)).unwrap();
        assert_eq!(json, r#""session.selectall""#);
        let back: Command = serde_json::from_str(r#""window.fullscreen""#).unwrap();
        assert_eq!(back, Command::Window(WindowCmd::Fullscreen));
        assert!(serde_json::from_str::<Command>(r#""window.nope""#).is_err());
    }
}
