import Foundation

/// The app's core, as the live one and the fake one both offer it.
///
/// The live one is ``LiveMobileCore``, over crates/ngterm-mobile; the fake one is NgtermCoreFakes' `FakeMobileCore`.
/// Their rules are the Rust core's (api.rs): each call's doc there says what it does and how it fails.
///
/// An async call that has an answer waits for it. A cancel of the caller's task ends that wait at once with
/// `CancellationError`, and the core still carries out what it was asked (as on Android): a cancelled connect goes on
/// connecting until ``disconnect(machineId:)``. An async call runs on its caller's executor and hands its command to
/// the core before its caller waits, so whatever the caller does next (a ``disconnect(machineId:)`` after a cancelled
/// connect, say) reaches the core after it. A synchronous call hands its command to the core and returns; it throws
/// only ``MobileError/Stopped``.
public protocol MobileCoreClient: AnyObject, Sendable {
    /// What the core tells the app on its own, in the order it told it: one stream for the core's life, for one
    /// consumer, which never waits on the core to take an event. It ends once the core is gone.
    var events: AsyncStream<MobileEvent> { get }

    /// Pairs with the machine of a pairing code: installs the phone's key there and pins its host key. The steps arrive
    /// as ``MobileEvent/pairing(machineId:step:)``, and an unknown host key waits for
    /// ``answerHostKey(machineId:fingerprint:trust:)``. The app saves the machine of a
    /// ``PairingOutcome/paired(machine:)``. The code in `request` is a credential: it goes into no log.
    nonisolated(nonsending) func pair(request: PairingRequest) async throws -> PairingOutcome

    /// Cancels the pairing of `machineId` (``MobileError/Cancelled``); nothing is pinned after it.
    func cancelPairing(machineId: String) throws

    /// Whether the catalogs of a desktop's windows are followed live, as a headless machine's is; off at first.
    func followWindows(_ follow: Bool) throws

    /// The kind of this phone, which a desktop shows on a pane that the phone leads.
    func setDevice(_ device: PhoneDevice) throws

    /// Whether the app takes the colors and cursor of an attached session's machine (the app's own setting); off at
    /// first. They arrive as ``MobileEvent/sessionLook(machineId:sessionId:look:)``.
    func useHostLook(_ usesLook: Bool) throws

    /// Whether the app draws the images that programs print in a pane; off at first, and a program that asks then
    /// learns that it cannot show any. Said once, before the first pane shows: a pane keeps what it started with.
    func showImages(_ shows: Bool) throws

    /// Answers the question `questionId` that `machineId` holds for the phones on the pane `paneId`.
    nonisolated(nonsending) func answerQuestion(
        machineId: String,
        paneId: String,
        questionId: String,
        answer: AskReply
    ) async throws -> QuestionOutcome

    /// Connects `machine`, answered once it is connected; a lost connection is retried from then on until
    /// ``disconnect(machineId:)``.
    nonisolated(nonsending) func connect(machine: Machine) async throws

    /// Closes the connection to `machineId` and cancels a connect in flight (``MobileError/Cancelled``).
    func disconnect(machineId: String) throws

    /// `machineId` signs in with the key `keyId` from its next connection attempt on.
    func useKey(machineId: String, keyId: String) throws

    /// The user's answer about the unknown host key `fingerprint` of `machineId`.
    func answerHostKey(machineId: String, fingerprint: String, trust: Bool) throws

    /// `machineId`'s sessions, as its tree lists them; they also arrive as ``MobileEvent/tree(machineId:sessions:)``.
    nonisolated(nonsending) func listSessions(machineId: String) async throws -> [RemoteSession]

    /// New Session on `machineId`, named `name` when given (a blank name is none).
    nonisolated(nonsending) func createSession(machineId: String, name: String?) async throws -> RemoteSession

    /// Duplicate Session: `machineId` copies its session `sessionId` as desktop's Duplicate does, answered as
    /// ``createSession(machineId:name:)`` is.
    nonisolated(nonsending) func duplicateSession(machineId: String, sessionId: String) async throws -> RemoteSession

    /// End Session: `machineId` closes its session `sessionId`, with no undo.
    nonisolated(nonsending) func endSession(machineId: String, sessionId: String) async throws

    /// Rename Session: `machineId` gives its session `sessionId` the name `name`; the listing with the new name
    /// arrives as ``MobileEvent/tree(machineId:sessions:hint:)``.
    nonisolated(nonsending) func renameSession(machineId: String, sessionId: String, name: String) async throws

    /// Attaches `sessionId` of `machineId`: its presentation stream opens and stays up until
    /// ``detachSession(machineId:sessionId:)``.
    nonisolated(nonsending) func attachSession(machineId: String, sessionId: String) async throws

    /// Detaches `sessionId` of `machineId`: its stream ends and its shown panes are hidden.
    func detachSession(machineId: String, sessionId: String) throws

    /// The device's network changed: every machine waiting to reconnect is retried at once.
    func networkChanged() throws

    /// How long a connect may take to reach a machine that sets no time of its own, in seconds, from the next connect
    /// or reconnect on; a value outside 1 to 300 sets 10.
    func setConnectTimeoutSecs(_ secs: UInt32)

    /// The app has nothing to keep connected: every connection closes quietly until ``resume()``.
    func suspend() throws

    /// Brings back what ``suspend()`` closed.
    func resume() throws

    /// The user's answer to the ask `askId` of an attached session.
    func answerAsk(machineId: String, sessionId: String, askId: String, reply: AskReply) throws

    /// The user's answer to the pick `pickId` of an attached session.
    func answerPick(machineId: String, sessionId: String, pickId: String, reply: PickReply) throws

    /// Shows the pane `paneId` of `sessionId` at `size`; showing a shown pane hands back a handle on the same pane.
    nonisolated(nonsending) func showPane(
        machineId: String,
        sessionId: String,
        paneId: String,
        size: PaneSize
    ) async throws -> any PaneClient

    /// Hides a shown pane: its handles go dead (``PaneInputError/Closed``).
    func hidePane(machineId: String, sessionId: String, paneId: String) throws

    /// Take control: a shown pane attaches again claiming the lead.
    func takeLead(machineId: String, sessionId: String, paneId: String) throws

    /// Tries a waiting pane again now: one waiting out its backoff attaches at once, and its machine, while it waits to
    /// reconnect, is tried at once.
    func retryPane(machineId: String, sessionId: String, paneId: String) throws

    /// The user's answer to a shown pane's clipboard read `readId`.
    func answerClipboardRead(
        machineId: String,
        sessionId: String,
        paneId: String,
        readId: UInt64,
        reply: ClipboardReply
    ) throws

    /// How the app's write `writeId` of a shown pane's program ended, once the clipboard took it or refused it.
    func completeClipboardWrite(
        machineId: String,
        sessionId: String,
        paneId: String,
        writeId: UInt64,
        status: ClipboardWriteStatus
    ) throws

    /// Opens the chat of a shown pane whose origin announced an agent: its events arrive as
    /// ``MobileEvent/chat(pane:events:)``, what becomes of it as ``MobileEvent/chatState(pane:state:)``. Reading claims
    /// nothing; opening an open chat changes nothing.
    nonisolated(nonsending) func openChat(machineId: String, sessionId: String, paneId: String) async throws

    /// Closes a pane's chat, reporting nothing.
    func closeChat(machineId: String, sessionId: String, paneId: String) throws

    /// The page of a pane's open chat before the oldest event it holds, oldest first: empty at the conversation's
    /// start.
    nonisolated(nonsending) func loadOlder(
        machineId: String,
        sessionId: String,
        paneId: String
    ) async throws -> [ChatEvent]

    /// The slash commands and skills of a pane's agent, for the composer's `/` menu.
    nonisolated(nonsending) func agentCommands(
        machineId: String,
        sessionId: String,
        paneId: String
    ) async throws -> [AgentCommand]

    /// Sends a file the chat composer attaches to `machineId`, which stores it for its agents to read, and answers the
    /// stored path. `progress` hears how much has gone (sent, total), on the core's thread. `cancel` stops it while
    /// bytes are still to go (``MobileError/Cancelled``), and the machine keeps nothing; a cancel of the caller's task
    /// only ends its wait.
    nonisolated(nonsending) func uploadFile(
        machineId: String,
        name: String,
        bytes: Data,
        progress: @escaping @Sendable (UInt64, UInt64) -> Void,
        cancel: UploadCancel
    ) async throws -> String
}
