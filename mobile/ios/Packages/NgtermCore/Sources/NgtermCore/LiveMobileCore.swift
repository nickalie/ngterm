import Foundation
import NgtermCoreBindings

/// The app's core over the linked Rust one (crates/ngterm-mobile).
///
/// It reaches machines over ssh through russh, with keys from the platform's ``KeyVault`` and host keys pinned in its
/// ``HostKeyStore``, and tells of what happens on ``events``. Dropping it ends ``events``, and the Rust core stops once
/// the calls still in flight have their answers.
public final class LiveMobileCore: MobileCoreClient {
    /// What the core tells the app on its own, fed by its event sink on the core's actor thread.
    public let events: AsyncStream<MobileEvent>
    internal let core: MobileCore
    private let sink: CoreEventSink

    /// Starts a core with keys from `vault` and pins in `hosts`, which it calls on its actor thread.
    ///
    /// - Throws: ``MobileError/Stopped`` when the core's actor can't start.
    public init(vault: any KeyVault, hosts: any HostKeyStore) throws {
        let (stream, feed) = CoreEventSink.makeStream()
        core = try MobileCore(sink: feed, vault: VaultBridge(vault), hosts: HostKeysBridge(hosts))
        events = stream
        sink = feed
    }

    /// Pairs with the machine of a pairing code (api.rs's `pair`).
    nonisolated(nonsending) public func pair(request: PairingRequest) async throws -> PairingOutcome {
        try await abandoningOnCancel { [core] in try await core.pair(request: request) }
    }

    /// Cancels the pairing of `machineId` (api.rs's `cancel_pairing`).
    public func cancelPairing(machineId: String) throws {
        try core.cancelPairing(machineId: machineId)
    }

    /// Follows the catalogs of a desktop's windows, or not (api.rs's `follow_windows`).
    public func followWindows(_ follow: Bool) throws {
        try core.followWindows(follow: follow)
    }

    /// Names this phone's kind (api.rs's `set_device`).
    public func setDevice(_ device: PhoneDevice) throws {
        try core.setDevice(device: device)
    }

    /// Takes the look of an attached session's machine, or not (api.rs's `use_host_look`).
    public func useHostLook(_ usesLook: Bool) throws {
        try core.useHostLook(usesLook: usesLook)
    }

    /// Takes the images that programs print, or not (api.rs's `show_images`).
    public func showImages(_ shows: Bool) throws {
        try core.showImages(shows: shows)
    }

    /// Answers a held question (api.rs's `answer_question`).
    nonisolated(nonsending) public func answerQuestion(
        machineId: String,
        paneId: String,
        questionId: String,
        answer: AskReply
    ) async throws -> QuestionOutcome {
        try await abandoningOnCancel { [core] in
            try await core.answerQuestion(
                machineId: machineId,
                paneId: paneId,
                questionId: questionId,
                answer: answer
            )
        }
    }

    /// Connects `machine` (api.rs's `connect`).
    nonisolated(nonsending) public func connect(machine: Machine) async throws {
        try await abandoningOnCancel { [core] in try await core.connect(machine: machine) }
    }

    /// Closes the connection to `machineId` (api.rs's `disconnect`).
    public func disconnect(machineId: String) throws {
        try core.disconnect(machineId: machineId)
    }

    /// Signs `machineId` in with `keyId` from its next attempt (api.rs's `use_key`).
    public func useKey(machineId: String, keyId: String) throws {
        try core.useKey(machineId: machineId, keyId: keyId)
    }

    /// Answers about an unknown host key (api.rs's `answer_host_key`).
    public func answerHostKey(machineId: String, fingerprint: String, trust: Bool) throws {
        try core.answerHostKey(machineId: machineId, fingerprint: fingerprint, trust: trust)
    }

    /// Lists the sessions of `machineId` (api.rs's `list_sessions`).
    nonisolated(nonsending) public func listSessions(machineId: String) async throws -> [RemoteSession] {
        try await abandoningOnCancel { [core] in try await core.listSessions(machineId: machineId) }
    }

    /// Creates a session on `machineId` (api.rs's `create_session`).
    nonisolated(nonsending) public func createSession(machineId: String, name: String?) async throws -> RemoteSession {
        try await abandoningOnCancel { [core] in try await core.createSession(machineId: machineId, name: name) }
    }

    /// Duplicates a session of `machineId` (api.rs's `duplicate_session`).
    nonisolated(nonsending) public func duplicateSession(
        machineId: String,
        sessionId: String
    ) async throws -> RemoteSession {
        try await abandoningOnCancel { [core] in
            try await core.duplicateSession(machineId: machineId, sessionId: sessionId)
        }
    }

    /// Ends a session of `machineId` (api.rs's `end_session`).
    nonisolated(nonsending) public func endSession(machineId: String, sessionId: String) async throws {
        try await abandoningOnCancel { [core] in
            try await core.endSession(machineId: machineId, sessionId: sessionId)
        }
    }

    /// Renames a session of `machineId` (api.rs's `rename_session`).
    nonisolated(nonsending) public func renameSession(machineId: String, sessionId: String, name: String) async throws {
        try await abandoningOnCancel { [core] in
            try await core.renameSession(machineId: machineId, sessionId: sessionId, name: name)
        }
    }

    /// Attaches a session of `machineId` (api.rs's `attach_session`).
    nonisolated(nonsending) public func attachSession(machineId: String, sessionId: String) async throws {
        try await abandoningOnCancel { [core] in
            try await core.attachSession(machineId: machineId, sessionId: sessionId)
        }
    }

    /// Detaches a session of `machineId` (api.rs's `detach_session`).
    public func detachSession(machineId: String, sessionId: String) throws {
        try core.detachSession(machineId: machineId, sessionId: sessionId)
    }

    /// Retries the machines waiting to reconnect (api.rs's `network_changed`).
    public func networkChanged() throws {
        try core.networkChanged()
    }

    /// Sets the app-wide connect timeout (api.rs's `set_connect_timeout_secs`).
    public func setConnectTimeoutSecs(_ secs: UInt32) {
        core.setConnectTimeoutSecs(secs: secs)
    }

    /// Closes every connection quietly (api.rs's `suspend`).
    public func suspend() throws {
        try core.suspend()
    }

    /// Brings back what ``suspend()`` closed (api.rs's `resume`).
    public func resume() throws {
        try core.resume()
    }

    /// Answers an ask of an attached session (api.rs's `answer_ask`).
    public func answerAsk(machineId: String, sessionId: String, askId: String, reply: AskReply) throws {
        try core.answerAsk(machineId: machineId, sessionId: sessionId, askId: askId, reply: reply)
    }

    /// Answers a pick of an attached session (api.rs's `answer_pick`).
    public func answerPick(machineId: String, sessionId: String, pickId: String, reply: PickReply) throws {
        try core.answerPick(machineId: machineId, sessionId: sessionId, pickId: pickId, reply: reply)
    }

    /// Shows a pane of an attached session (api.rs's `show_pane`).
    nonisolated(nonsending) public func showPane(
        machineId: String,
        sessionId: String,
        paneId: String,
        size: PaneSize
    ) async throws -> any PaneClient {
        try await abandoningOnCancel { [core] in
            try await core.showPane(machineId: machineId, sessionId: sessionId, paneId: paneId, size: size)
        }
    }

    /// Hides a shown pane (api.rs's `hide_pane`).
    public func hidePane(machineId: String, sessionId: String, paneId: String) throws {
        try core.hidePane(machineId: machineId, sessionId: sessionId, paneId: paneId)
    }

    /// Takes the lead of a shown pane's session (api.rs's `take_lead`).
    public func takeLead(machineId: String, sessionId: String, paneId: String) throws {
        try core.takeLead(machineId: machineId, sessionId: sessionId, paneId: paneId)
    }

    /// Tries a waiting pane again now (api.rs's `retry_pane`).
    public func retryPane(machineId: String, sessionId: String, paneId: String) throws {
        try core.retryPane(machineId: machineId, sessionId: sessionId, paneId: paneId)
    }

    /// Answers a shown pane's clipboard read (api.rs's `answer_clipboard_read`).
    public func answerClipboardRead(
        machineId: String,
        sessionId: String,
        paneId: String,
        readId: UInt64,
        reply: ClipboardReply
    ) throws {
        try core.answerClipboardRead(
            machineId: machineId,
            sessionId: sessionId,
            paneId: paneId,
            readId: readId,
            reply: reply
        )
    }

    /// Completes a shown pane's clipboard write (api.rs's `complete_clipboard_write`).
    public func completeClipboardWrite(
        machineId: String,
        sessionId: String,
        paneId: String,
        writeId: UInt64,
        status: ClipboardWriteStatus
    ) throws {
        try core.completeClipboardWrite(
            machineId: machineId,
            sessionId: sessionId,
            paneId: paneId,
            writeId: writeId,
            status: status
        )
    }

    /// Opens a shown pane's chat (api.rs's `open_chat`).
    nonisolated(nonsending) public func openChat(machineId: String, sessionId: String, paneId: String) async throws {
        try await abandoningOnCancel { [core] in
            try await core.openChat(machineId: machineId, sessionId: sessionId, paneId: paneId)
        }
    }

    /// Closes a pane's chat (api.rs's `close_chat`).
    public func closeChat(machineId: String, sessionId: String, paneId: String) throws {
        try core.closeChat(machineId: machineId, sessionId: sessionId, paneId: paneId)
    }

    /// The page of a chat before what it holds (api.rs's `load_older`).
    nonisolated(nonsending) public func loadOlder(
        machineId: String,
        sessionId: String,
        paneId: String
    ) async throws -> [ChatEvent] {
        try await abandoningOnCancel { [core] in
            try await core.loadOlder(machineId: machineId, sessionId: sessionId, paneId: paneId)
        }
    }

    /// A pane's agent's commands (api.rs's `agent_commands`).
    nonisolated(nonsending) public func agentCommands(
        machineId: String,
        sessionId: String,
        paneId: String
    ) async throws -> [AgentCommand] {
        try await abandoningOnCancel { [core] in
            try await core.agentCommands(machineId: machineId, sessionId: sessionId, paneId: paneId)
        }
    }

    /// Sends a file to the machine (api.rs's `upload_file_cancellable`), stopped through `cancel`.
    @preconcurrency
    nonisolated(nonsending) public func uploadFile(
        machineId: String,
        name: String,
        bytes: Data,
        progress: @escaping @Sendable (UInt64, UInt64) -> Void,
        cancel: UploadCancel
    ) async throws -> String {
        let told = ProgressBridge(progress)
        return try await abandoningOnCancel { [core] in
            try await core.uploadFileCancellable(
                machineId: machineId,
                name: name,
                bytes: bytes,
                progress: told,
                cancel: cancel.token
            )
        }
    }

    deinit {
        sink.finish()
    }
}
