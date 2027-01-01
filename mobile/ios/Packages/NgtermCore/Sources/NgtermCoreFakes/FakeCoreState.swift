#if NGTERM_FAKES
    import NgtermCore

    /// What a ``FakeMobileCore`` holds, under its lock.
    internal struct FakeCoreState {
        /// How a connect's wait for the user ended.
        internal enum Outcome {
            /// The user accepted: trusted the host key, signed in.
            case accepted
            /// A disconnect overtook the wait.
            case overtaken
            /// The user refused, or didn't finish.
            case refused
        }

        /// A connect's question about an unknown host key: the key on offer, and the gate its answer opens.
        internal struct Question {
            internal let offered: String
            internal let answer: FakeGate<Outcome>
        }

        internal var recorded: [FakeCall] = []
        // what each pairing reports and how it ends, by machine id
        internal var pairingSteps: [String: [PairingStep]] = [:]
        internal var pairingOutcomes: [String: PairingOutcome] = [:]
        // what the next answers to a held question get, before the fake's own rule
        internal var questionOutcomes: [QuestionOutcome] = []
        // each machine's cancelled pairings so far: a pairing made before the latest one is cancelled
        internal var pairingCancels: [String: UInt64] = [:]
        internal var emitted: [MobileEvent] = []
        internal var failures: [String: MobileError] = [:]
        internal var holds: [String: FakeGate<Void>] = [:]
        // each machine's disconnects so far: a connect made before the latest one is cancelled
        internal var attempts: [String: UInt64] = [:]
        // each machine's record as connected, by id
        internal var records: [String: Machine] = [:]
        internal var connected: Set<String> = []
        internal var hostKeys: [String: String] = [:]
        internal var questions: [String: Question] = [:]
        internal var signIns: [String: FakeSignIn] = [:]
        // each machine's connect waiting for the user to sign in
        internal var signInWaits: [String: FakeGate<Outcome>] = [:]
        internal var created = 0
        internal var sessions: [String: [RemoteSession]] = [:]
        // each machine's last listing: what listSessions or createSession last answered
        internal var listings: [String: [RemoteSession]] = [:]
        internal var hints: [String: String] = [:]
        internal var panes: [String: Set<String>] = [:]
        // each machine's sessions' panes at its last listing, by machine id then session id
        internal var listedPanes: [String: [String: Set<String>]] = [:]
        internal var shown: [PaneRef: any PaneClient] = [:]
        // what each session's stream says as it is attached, by session id
        internal var attachEvents: [String: [MobileEvent]] = [:]
        // what the origin tells once an ask is answered, by FakeMobileCore.answerKey
        internal var answerEvents: [String: [MobileEvent]] = [:]
        // what the origin tells as a pane not shown yet is shown, by pane
        internal var showEvents: [PaneRef: [MobileEvent]] = [:]
        // what the origin tells once this device takes a pane's lead, by pane
        internal var takeLeadEvents: [PaneRef: [MobileEvent]] = [:]
        // what the core tells once a waiting pane is tried again, by pane
        internal var retryEvents: [PaneRef: [MobileEvent]] = [:]
        internal var paneFactory: FakeMobileCore.PaneFactory
        // the chats open
        internal var chats: Set<PaneRef> = []
        // what each pane's chat says as it opens
        internal var chatEvents: [PaneRef: [ChatEvent]] = [:]
        // each pane's older pages, newest first, which loadOlder hands out in turn
        internal var olderPages: [PaneRef: [[ChatEvent]]] = [:]
        // each pane's agent commands
        internal var catalogs: [PaneRef: [AgentCommand]] = [:]
        // the pages open, and what a test gives them
        internal var pages = FakePageWorld()
        // each upload's name and size, in order
        internal var uploads: [FakeUpload] = []
        // each upload call's cancel token, in order
        internal var uploadTokens: [UploadCancel] = []

        /// Records an async call, taking its queued failure and its gate for ``FakeHeldCall/pass()``.
        internal mutating func recordHeld(_ method: String, _ args: [any Hashable & Sendable]) -> FakeHeldCall {
            recorded.append(FakeCall(method, args))
            return FakeHeldCall(failure: failures.removeValue(forKey: method), hold: holds.removeValue(forKey: method))
        }

        /// The sessions of `machineId`, which must be connected.
        internal func sessionsOf(_ machineId: String) throws(MobileError) -> [RemoteSession] {
            guard connected.contains(machineId) else {
                throw MobileError.NotConnected(machineId: machineId)
            }
            return sessions[machineId] ?? []
        }

        /// Refuses a chat call on `sessionId` of `machineId` when its last listing named the session agterm's, which
        /// has no agent chat view, as the core does; without `sessionId` (an upload, which goes to the machine), when
        /// every session it listed was agterm's: a machine that runs ngterm beside it is ngterm's.
        internal func offersChat(_ machineId: String, sessionId: String?) throws(MobileError) {
            let listing = listings[machineId] ?? []
            let isAgterm =
                if let sessionId {
                    listing.contains { $0.id == sessionId && $0.peer == .agterm }
                } else {
                    !listing.isEmpty && listing.allSatisfy { $0.peer == .agterm }
                }
            if isAgterm {
                throw MobileError.Remote(reason: FakeMobileCore.noChatOnAgterm)
            }
        }

        /// The session `sessionId` of the last listing of `machineId`.
        internal func listed(_ machineId: String, _ sessionId: String) throws(MobileError) -> RemoteSession {
            _ = try sessionsOf(machineId)
            guard let session = listings[machineId]?.first(where: { $0.id == sessionId }) else {
                throw MobileError.NotListed(sessionId: sessionId)
            }
            return session
        }

        /// Keeps the sessions of `machineId` as its listing, with their panes, and hands them back.
        internal mutating func keepListing(_ machineId: String) throws(MobileError) -> [RemoteSession] {
            let listing = try sessionsOf(machineId)
            listings[machineId] = listing
            var listed: [String: Set<String>] = [:]
            for session in listing {
                listed[session.id] = panes[session.id]
            }
            listedPanes[machineId] = listed
            return listing
        }

        /// Forgets the connection of `machineId`, its listing and its shown panes.
        internal mutating func drop(_ machineId: String) {
            shown = shown.filter { $0.key.machineId != machineId }
            chats = chats.filter { $0.machineId != machineId }
            connected.remove(machineId)
            records[machineId] = nil
            listings[machineId] = nil
            listedPanes[machineId] = nil
        }
    }
#endif
