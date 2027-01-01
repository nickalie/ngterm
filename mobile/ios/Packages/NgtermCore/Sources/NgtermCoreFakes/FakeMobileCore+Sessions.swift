#if NGTERM_FAKES
    import NgtermCore

    // The fake core's sessions and panes, and the calls it only records.
    extension FakeMobileCore {
        /// Answers the machine's sessions, kept as its listing and delivered as a tree.
        nonisolated(nonsending) public func listSessions(machineId: String) async throws -> [RemoteSession] {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("listSessions", [machineId])
                try await call.pass()
                return try keepListing(machineId)
            }
        }

        /// Adds a session named `name` (a blank name is none), answered once the listing that has it is delivered.
        nonisolated(nonsending) public func createSession(
            machineId: String,
            name: String?
        ) async throws -> RemoteSession {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("createSession", [machineId, name])
                try await call.pass()
                let session = try state.withLock { state throws(MobileError) in
                    _ = try state.sessionsOf(machineId)
                    state.created += 1
                    let named = name.flatMap { $0.allSatisfy(\.isWhitespace) ? nil : $0 }
                    let number = state.created
                    let session = fakeSession(id: "fake-\(number)", name: named ?? "session \(number)")
                    state.sessions[machineId, default: []].append(session)
                    return session
                }
                _ = try keepListing(machineId)
                return session
            }
        }

        /// Copies a session of ``sessions`` right after it, with a name of its own and no parent or context (desktop's
        /// Duplicate opens a plain session where the source was), answered once the listing that has it is delivered.
        nonisolated(nonsending) public func duplicateSession(
            machineId: String,
            sessionId: String
        ) async throws -> RemoteSession {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("duplicateSession", [machineId, sessionId])
                try await call.pass()
                let copy = try state.withLock { state throws(MobileError) in
                    let sessions = try state.sessionsOf(machineId)
                    guard let index = sessions.firstIndex(where: { $0.id == sessionId }) else {
                        throw MobileError.Remote(reason: "no session \(sessionId)")
                    }
                    state.created += 1
                    let number = state.created
                    var copy = sessions[index]
                    copy.id = "fake-\(number)"
                    copy.name = "session \(number)"
                    copy.parent = nil
                    copy.context = nil
                    state.sessions[machineId, default: []].insert(copy, at: index + 1)
                    return copy
                }
                _ = try keepListing(machineId)
                return copy
            }
        }

        /// Ends a session of ``sessions``, delivering the kept listing without it, if one is kept.
        nonisolated(nonsending) public func endSession(machineId: String, sessionId: String) async throws {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("endSession", [machineId, sessionId])
                try await call.pass()
                let (listed, tree, hint) = try state.withLock { state throws(MobileError) in
                    let sessions = try state.sessionsOf(machineId)
                    guard sessions.contains(where: { $0.id == sessionId }) else {
                        throw MobileError.Remote(reason: "no session \(sessionId)")
                    }
                    state.sessions[machineId] = sessions.filter { $0.id != sessionId }
                    guard let listing = state.listings[machineId] else {
                        return (false, [RemoteSession](), String?.none)
                    }
                    let kept = listing.filter { $0.id != sessionId }
                    state.listings[machineId] = kept
                    return (true, kept, state.hints[machineId])
                }
                if listed {
                    emit(.tree(machineId: machineId, sessions: tree, hint: hint))
                }
            }
        }

        /// Renames a session of ``sessions``, delivering the kept listing with its new name, if one is kept.
        nonisolated(nonsending) public func renameSession(
            machineId: String,
            sessionId: String,
            name: String
        ) async throws {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("renameSession", [machineId, sessionId, name])
                try await call.pass()
                let kept: (rows: [RemoteSession], hint: String?)? = try state.withLock { state throws(MobileError) in
                    var sessions = try state.sessionsOf(machineId)
                    guard let index = sessions.firstIndex(where: { $0.id == sessionId }) else {
                        throw MobileError.Remote(reason: "no session \(sessionId)")
                    }
                    sessions[index].name = name
                    state.sessions[machineId] = sessions
                    guard var listing = state.listings[machineId] else {
                        return nil
                    }
                    for row in listing.indices where listing[row].id == sessionId {
                        listing[row].name = name
                    }
                    state.listings[machineId] = listing
                    return (listing, state.hints[machineId])
                }
                if let kept {
                    emit(.tree(machineId: machineId, sessions: kept.rows, hint: kept.hint))
                }
            }
        }

        /// Attaches a session of the machine's last listing, then delivers what its stream says (``attachEvents``); a
        /// page row, or an ended one whose server scratch no longer runs, is refused in the real core's words.
        nonisolated(nonsending) public func attachSession(machineId: String, sessionId: String) async throws {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("attachSession", [machineId, sessionId])
                try await call.pass()
                try state.withLock { state throws(MobileError) in
                    let session = try state.listed(machineId, sessionId)
                    let host = state.records[machineId].map(shownName) ?? machineId
                    if session.page != nil {
                        throw MobileError.Remote(reason: "\(session.name) is a page on \(host); \(Self.pagesNotShown)")
                    }
                    if session.ended, session.scratch == nil {
                        throw MobileError.Remote(reason: "the session has ended on \(host)")
                    }
                    for event in state.attachEvents[sessionId] ?? [] {
                        emit(event, in: &state)
                    }
                }
            }
        }

        /// Hides the session's shown panes.
        public func detachSession(machineId: String, sessionId: String) throws {
            try record("detachSession", [machineId, sessionId])
            state.withLock { state in
                state.shown = state.shown.filter { $0.key.machineId != machineId || $0.key.sessionId != sessionId }
                state.chats = state.chats.filter { $0.machineId != machineId || $0.sessionId != sessionId }
            }
            closePages { !$0.isSession && $0.machineId == machineId && $0.sessionId == sessionId }
        }

        /// Shows a pane of a session of the machine's last listing: the one shown already, or the factory's.
        nonisolated(nonsending) public func showPane(
            machineId: String,
            sessionId: String,
            paneId: String,
            size: PaneSize
        ) async throws -> any PaneClient {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("showPane", [machineId, sessionId, paneId, size])
                try await call.pass()
                let ref = PaneRef(machineId: machineId, sessionId: sessionId, paneId: paneId)
                let (shown, factory) = try state.withLock { state throws(MobileError) in
                    _ = try state.listed(machineId, sessionId)
                    let known = state.listedPanes[machineId]?[sessionId]?.contains(paneId) ?? false
                    guard known || state.panes[sessionId] == nil else {
                        throw MobileError.Remote(reason: Self.unknownPane)
                    }
                    return (state.shown[ref], state.paneFactory)
                }
                if let shown {
                    return shown
                }
                let made = factory(machineId, sessionId, paneId, size)
                return state.withLock { state in
                    if let other = state.shown[ref] {
                        return other
                    }
                    state.shown[ref] = made
                    for event in state.showEvents[ref] ?? [] {
                        emit(event, in: &state)
                    }
                    return made
                }
            }
        }

        /// Hides a shown pane.
        public func hidePane(machineId: String, sessionId: String, paneId: String) throws {
            try record("hidePane", [machineId, sessionId, paneId])
            let ref = PaneRef(machineId: machineId, sessionId: sessionId, paneId: paneId)
            state.withLock { state in
                state.shown[ref] = nil
                state.chats.remove(ref)
            }
        }

        /// Records the call, then delivers what ``takeLeadEvents`` holds for the pane.
        public func takeLead(machineId: String, sessionId: String, paneId: String) throws {
            try record("takeLead", [machineId, sessionId, paneId])
            let pane = PaneRef(machineId: machineId, sessionId: sessionId, paneId: paneId)
            state.withLock { state in
                for event in state.takeLeadEvents[pane] ?? [] {
                    emit(event, in: &state)
                }
            }
        }

        /// Records the call, then delivers what ``retryEvents`` holds for the pane.
        public func retryPane(machineId: String, sessionId: String, paneId: String) throws {
            try record("retryPane", [machineId, sessionId, paneId])
            let pane = PaneRef(machineId: machineId, sessionId: sessionId, paneId: paneId)
            state.withLock { state in
                for event in state.retryEvents[pane] ?? [] {
                    emit(event, in: &state)
                }
            }
        }

        /// Records the call, then delivers what ``answerEvents`` says the answer makes the origin tell.
        public func answerAsk(machineId: String, sessionId: String, askId: String, reply: AskReply) throws {
            try record("answerAsk", [machineId, sessionId, askId, reply])
            let key = Self.answerKey(askId: askId, button: reply.button)
            state.withLock { state in
                for event in state.answerEvents[key] ?? [] {
                    emit(event, in: &state)
                }
            }
        }

        /// Records the call.
        public func answerPick(machineId: String, sessionId: String, pickId: String, reply: PickReply) throws {
            try record("answerPick", [machineId, sessionId, pickId, reply])
        }

        /// Records the call.
        public func answerClipboardRead(
            machineId: String,
            sessionId: String,
            paneId: String,
            readId: UInt64,
            reply: ClipboardReply
        ) throws {
            try record("answerClipboardRead", [machineId, sessionId, paneId, readId, reply])
        }

        /// Records the call.
        public func completeClipboardWrite(
            machineId: String,
            sessionId: String,
            paneId: String,
            writeId: UInt64,
            status: ClipboardWriteStatus
        ) throws {
            try record("completeClipboardWrite", [machineId, sessionId, paneId, writeId, status])
        }

        /// Records the call.
        public func networkChanged() throws {
            try record("networkChanged", [])
        }

        /// Records the call.
        public func setConnectTimeoutSecs(_ secs: UInt32) {
            state.withLock { $0.recorded.append(FakeCall("setConnectTimeoutSecs", [secs])) }
        }

        /// Records the call.
        public func suspend() throws {
            try record("suspend", [])
        }

        /// Records the call.
        public func resume() throws {
            try record("resume", [])
        }

        /// Keeps the machine's sessions as its listing and delivers them, as the real core does with a fresh listing.
        private func keepListing(_ machineId: String) throws(MobileError) -> [RemoteSession] {
            let (listing, hint) = try state.withLock { state throws(MobileError) in
                (try state.keepListing(machineId), state.hints[machineId])
            }
            emit(.tree(machineId: machineId, sessions: listing, hint: hint))
            return listing
        }
    }

    // the real core's `shown_name`: the trimmed label, or the host when the label is blank
    private func shownName(_ machine: Machine) -> String {
        let label = machine.label.trimmingCharacters(in: .whitespacesAndNewlines)
        return label.isEmpty ? machine.host : label
    }
#endif
