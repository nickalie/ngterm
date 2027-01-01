// swiftlint:disable:this file_name - the file holds the core's type aliases, none of which names it
import NgtermCoreBindings

// The core's records, enums and errors, under the facade's names: the app reaches the core through NgtermCore only,
// and the generated bindings stay this package's own. Their docs are the Rust ones (crates/ngterm-mobile, api.rs and
// the modules it names), which UniFFI copies into the bindings.

/// One entry of the chat composer's `/` menu: an agent's slash command or skill.
public typealias AgentCommand = NgtermCoreBindings.AgentCommand
/// Where a `/` menu entry comes from.
public typealias AgentCommandKind = NgtermCoreBindings.AgentCommandKind
/// What became of a chat action on a pane's agent.
public typealias AgentInputOutcome = NgtermCoreBindings.AgentInputOutcome
/// The diagnostic log: the core's lines and the app's own, in files that survive a restart.
public typealias AppLogProtocol = NgtermCoreBindings.AppLogProtocol
/// The user's answer to an ask: a button, typed text or the choices picked.
public typealias AskReply = NgtermCoreBindings.AskReply
/// A cell of a pane's grid: `x` its column, `y` its row in the viewport.
public typealias CellPoint = NgtermCoreBindings.CellPoint
/// Where a headless machine's catalog stream is: what its session list follows live.
public typealias CatalogState = NgtermCoreBindings.CatalogState
/// A permission prompt a pane's agent waits on, from its hook payload.
public typealias ChatApproval = NgtermCoreBindings.ChatApproval
/// What a chat event says.
public typealias ChatBody = NgtermCoreBindings.ChatBody
/// One event of a pane's chat; a later one with the same id updates the item an earlier one made.
public typealias ChatEvent = NgtermCoreBindings.ChatEvent
/// What a chat notice reports.
public typealias ChatNoticeKind = NgtermCoreBindings.ChatNoticeKind
/// Claude's `AskUserQuestion`: its questions, and once answered, the answer the agent got.
public typealias ChatQuestion = NgtermCoreBindings.ChatQuestion
/// One question of an `AskUserQuestion`.
public typealias ChatQuestionItem = NgtermCoreBindings.ChatQuestionItem
/// One option of a question.
public typealias ChatQuestionOption = NgtermCoreBindings.ChatQuestionOption
/// What became of a pane's open chat, besides its events.
public typealias ChatState = NgtermCoreBindings.ChatState
/// A tool call of a chat, and once its result is written, how it went.
public typealias ChatTool = NgtermCoreBindings.ChatTool
/// What a tool does, for its glyph.
public typealias ChatToolKind = NgtermCoreBindings.ChatToolKind
/// Where a tool call or a question stands.
public typealias ChatToolStatus = NgtermCoreBindings.ChatToolStatus
/// How much of a limit is used, and when it resets.
public typealias ChatUsage = NgtermCoreBindings.ChatUsage
/// One representation of a clipboard value: its MIME type and bytes.
public typealias ClipboardPart = NgtermCoreBindings.ClipboardPart
/// How a program's clipboard read is answered: unasked, asked, or asked for the one read.
public typealias ClipboardReadConsent = NgtermCoreBindings.ClipboardReadConsent
/// What the app knows of a clipboard read when it decides how to answer it.
public typealias ClipboardReadFacts = NgtermCoreBindings.ClipboardReadFacts
/// The app's answer to a pane's clipboard read.
public typealias ClipboardReply = NgtermCoreBindings.ClipboardReply
/// How the app's write of a program's clipboard value ended.
public typealias ClipboardWriteStatus = NgtermCoreBindings.ClipboardWriteStatus
/// How an exported key is protected: under a passphrase, or not at all.
public typealias ExportProtection = NgtermCoreBindings.ExportProtection
/// Why a key could not be made, imported or exported.
public typealias KeyError = NgtermCoreBindings.KeyError
/// A private key in OpenSSH form, with the line for the machine's `authorized_keys` and its fingerprint.
public typealias KeyPair = NgtermCoreBindings.KeyPair
/// Why the diagnostic log could not be exported.
public typealias LogError = NgtermCoreBindings.LogError
/// A diagnostic log line's level.
public typealias LogLevel = NgtermCoreBindings.LogLevel
/// A machine the app knows, as it stores it and passes it in.
public typealias Machine = NgtermCoreBindings.Machine
/// A machine's connection.
public typealias MachineState = NgtermCoreBindings.MachineState
/// Why a core call failed.
public typealias MobileError = NgtermCoreBindings.MobileError
/// What the core tells the app on its own, through ``MobileCoreClient/events``.
public typealias MobileEvent = NgtermCoreBindings.MobileEvent
/// Which clipboard a pane's program reads or writes.
public typealias PaneClipboard = NgtermCoreBindings.PaneClipboard
/// The app's appearance a pane's terminal reports to programs: light or dark.
public typealias PaneColorScheme = NgtermCoreBindings.PaneColorScheme
/// The colors a pane's terminal starts from: the view's theme.
public typealias PaneColors = NgtermCoreBindings.PaneColors
/// How a shown pane's attach ended.
public typealias PaneEnd = NgtermCoreBindings.PaneEnd
/// The pixels of an image on a pane's screen: 8-bit RGBA, premultiplied, rows top to bottom with no padding.
public typealias PaneImage = NgtermCoreBindings.PaneImage
/// Why a pane refused input.
public typealias PaneInputError = NgtermCoreBindings.PaneInputError
/// A key for a pane, with its modifiers and the text it produces.
public typealias PaneKey = NgtermCoreBindings.PaneKey
/// Whether a pane key is pressed, repeated or released.
public typealias PaneKeyAction = NgtermCoreBindings.PaneKeyAction
/// The panel along the bottom of a shown pane whose attach ended: reconnecting, with why the link went, or ended.
public typealias PaneNotice = NgtermCoreBindings.PaneNotice
/// A pointer event for a pane's program.
public typealias PaneMouse = NgtermCoreBindings.PaneMouse
/// What a pointer event does: press, release or motion.
public typealias PaneMouseAction = NgtermCoreBindings.PaneMouseAction
/// A pointer event's button.
public typealias PaneMouseButton = NgtermCoreBindings.PaneMouseButton
/// What a machine's app offers beyond the protocol both apps speak, and the line the app shows about it.
public typealias PeerCapabilities = NgtermCoreBindings.PeerCapabilities
/// The app on a machine's far side: ngterm, or upstream agterm with fewer features.
public typealias PeerKind = NgtermCoreBindings.PeerKind
/// What a page's web view must do.
public typealias PageCommand = NgtermCoreBindings.PageCommand
/// The cookie a page's web view gets before its first load; its value is a secret.
public typealias PageCookie = NgtermCoreBindings.PageCookie
/// Why a page went: closed here, taken back by its machine, or lost with its connection.
public typealias PageEnd = NgtermCoreBindings.PageEnd
/// Why a page's read or request failed, in words for the page.
public typealias PageError = NgtermCoreBindings.PageError
/// A file that a page read from its machine.
public typealias PageFile = NgtermCoreBindings.PageFile
/// A handler that a page's scripts post to, in the one world that has it.
public typealias PageHandler = NgtermCoreBindings.PageHandler
/// How a page's load stands.
public typealias PageLoad = NgtermCoreBindings.PageLoad
/// What a page's web view does with a navigation.
public typealias PageNavigation = NgtermCoreBindings.PageNavigation
/// What a page's web view did.
public typealias PageReport = NgtermCoreBindings.PageReport
/// A script to install in a page.
public typealias PageScript = NgtermCoreBindings.PageScript
/// How a page session stands.
public typealias PageSessionState = NgtermCoreBindings.PageSessionState
/// All that a page's web view is made with.
public typealias PageSetup = NgtermCoreBindings.PageSetup
/// Where a navigation of a page would land: the main frame, another frame, or a new window.
public typealias PageTarget = NgtermCoreBindings.PageTarget
/// Where the text of a page's HTML file is, and the policy of the answer there.
public typealias PageText = NgtermCoreBindings.PageText
/// The colors that the pages are drawn in.
public typealias PageTheme = NgtermCoreBindings.PageTheme
/// A shown pane: its machine, its session and its identity there.
public typealias PaneRef = NgtermCoreBindings.PaneRef
/// A shown pane's role at its session.
public typealias PaneRole = NgtermCoreBindings.PaneRole
/// What became of a paste.
public typealias PaneSendOutcome = NgtermCoreBindings.PaneSendOutcome
/// A pane's grid: its columns and rows and the cell's size in pixels.
public typealias PaneSize = NgtermCoreBindings.PaneSize
/// A wheel turn or scroll gesture over a pane.
public typealias PaneWheel = NgtermCoreBindings.PaneWheel
/// Where a wheel turn went.
public typealias PaneWheelOutcome = NgtermCoreBindings.PaneWheelOutcome
/// A session a list gives the search, under its parent.
public typealias ListedSession = NgtermCoreBindings.ListedSession
/// A row a session list shows: its companions' count and whether they are hidden.
public typealias ShownSession = NgtermCoreBindings.ShownSession
/// A session collapsed on one machine.
public typealias CollapsedSession = NgtermCoreBindings.CollapsedSession
/// A machine's sessions, as ``waitingSessions(_:)`` takes them.
public typealias MachineSessions = NgtermCoreBindings.MachineSessions
/// A session that waits for the user, listed apart from its machine's list.
public typealias WaitingSession = NgtermCoreBindings.WaitingSession
/// The user's answer to a pick: an item, the search text, or none.
public typealias PickReply = NgtermCoreBindings.PickReply
/// One row a pick shows: an item, or the search text as the answer.
public typealias PickRow = NgtermCoreBindings.PickRow
/// What a pairing code says about its machine, without its credential.
public typealias PairingOffer = NgtermCoreBindings.PairingOffer
/// How a pairing ended.
public typealias PairingOutcome = NgtermCoreBindings.PairingOutcome
/// A pairing that the app asks for.
public typealias PairingRequest = NgtermCoreBindings.PairingRequest
/// Where a pairing is.
public typealias PairingStep = NgtermCoreBindings.PairingStep
/// The kind of phone that the app runs on.
public typealias PhoneDevice = NgtermCoreBindings.PhoneDevice
/// This app's role on an attached session.
public typealias PresentationRole = NgtermCoreBindings.PresentationRole
/// A question that a machine holds for the phones.
public typealias HeldQuestion = NgtermCoreBindings.HeldQuestion
/// The terminal look of an attached session's machine: its colors and cursor.
public typealias HostLook = NgtermCoreBindings.HostLook
/// What became of the answer to a held question.
public typealias QuestionOutcome = NgtermCoreBindings.QuestionOutcome
/// One question's answer: the option labels picked, and the text typed into its free-form option.
public typealias QuestionAnswer = NgtermCoreBindings.QuestionAnswer
/// An ask from an attached session.
public typealias RemoteAsk = NgtermCoreBindings.RemoteAsk
/// A button of an ask.
public typealias RemoteAskButton = NgtermCoreBindings.RemoteAskButton
/// A choice of an ask.
public typealias RemoteAskChoice = NgtermCoreBindings.RemoteAskChoice
/// The choices an ask offers.
public typealias RemoteAskChoices = NgtermCoreBindings.RemoteAskChoices
/// The text input an ask asks for.
public typealias RemoteAskInput = NgtermCoreBindings.RemoteAskInput
/// A pick an attached session's origin bound to it and handed over.
public typealias RemotePick = NgtermCoreBindings.RemotePick
/// An item of a pick.
public typealias RemotePickItem = NgtermCoreBindings.RemotePickItem
/// The HUD panel over an attached session.
public typealias RemoteHud = NgtermCoreBindings.RemoteHud
/// An attached session's panes and their arrangement.
public typealias RemoteLayout = NgtermCoreBindings.RemoteLayout
/// A notification from an attached session.
public typealias RemoteNotice = NgtermCoreBindings.RemoteNotice
/// The progress that the program of a pane reports.
public typealias RemoteProgress = NgtermCoreBindings.RemoteProgress
/// A page that a machine opened: over a pane, over a whole session, or as a page session.
public typealias RemotePage = NgtermCoreBindings.RemotePage
/// A session as a machine's tree lists it.
public typealias RemoteSession = NgtermCoreBindings.RemoteSession
/// An attached session's agent status.
public typealias RemoteStatus = NgtermCoreBindings.RemoteStatus
/// An attached session's presentation stream's state.
public typealias StreamState = NgtermCoreBindings.StreamState
/// Why a ``KeyVault`` could not hand over a key.
public typealias VaultError = NgtermCoreBindings.VaultError
