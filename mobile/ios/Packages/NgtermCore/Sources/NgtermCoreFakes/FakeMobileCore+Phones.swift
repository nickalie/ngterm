#if NGTERM_FAKES
    import NgtermCore

    // The fake core's pairings and held questions, and the phone's own settings.
    extension FakeMobileCore {
        /// Reports the machine's ``pairingSteps``, then ends as its ``pairingOutcomes`` says.
        nonisolated(nonsending) public func pair(request: PairingRequest) async throws -> PairingOutcome {
            try await abandoningOnCancel { [self] in
                let machineId = request.machineId
                let (call, before) = state.withLock { state in
                    (state.recordHeld("pair", [request]), state.pairingCancels[machineId])
                }
                for step in pairingSteps[machineId] ?? [] {
                    emit(.pairing(machineId: machineId, step: step))
                }
                try await call.pass()
                return try state.withLock { state throws(MobileError) in
                    guard state.pairingCancels[machineId] == before else {
                        throw MobileError.Cancelled
                    }
                    return state.pairingOutcomes[machineId] ?? .notACode
                }
            }
        }

        /// Cancels the machine's pairing, which ends once its gate opens.
        public func cancelPairing(machineId: String) throws {
            try record("cancelPairing", [machineId])
            state.withLock { $0.pairingCancels[machineId, default: 0] += 1 }
        }

        /// Records the call.
        public func followWindows(_ follow: Bool) throws {
            try record("followWindows", [follow])
        }

        /// Records the call.
        public func setDevice(_ device: PhoneDevice) throws {
            try record("setDevice", [device])
        }

        /// Records the call.
        public func useHostLook(_ usesLook: Bool) throws {
            try record("useHostLook", [usesLook])
        }

        /// Records the call.
        public func showImages(_ shows: Bool) throws {
            try record("showImages", [shows])
        }

        /// Takes one answer to a question that a session of ``sessions`` holds, after any ``questionOutcomes``.
        nonisolated(nonsending) public func answerQuestion(
            machineId: String,
            paneId: String,
            questionId: String,
            answer: AskReply
        ) async throws -> QuestionOutcome {
            try await abandoningOnCancel { [self] in
                let call = recordHeld("answerQuestion", [machineId, paneId, questionId, answer])
                try await call.pass()
                let queued = state.withLock { state in
                    state.questionOutcomes.isEmpty ? nil : state.questionOutcomes.removeFirst()
                }
                if let queued {
                    return queued
                }
                typealias Answered = (outcome: QuestionOutcome, left: [RemoteSession])
                let answered = try state.withLock { state throws(MobileError) -> Answered in
                    var sessions = try state.sessionsOf(machineId)
                    let asking = sessions.firstIndex { session in
                        session.question?.ask.id == questionId && session.question?.paneId == paneId
                    }
                    guard let asking else {
                        return (.ended, sessions)
                    }
                    sessions[asking].question = nil
                    state.sessions[machineId] = sessions
                    return (.accepted, sessions)
                }
                if answered.outcome == .accepted {
                    emit(.tree(machineId: machineId, sessions: answered.left, hint: nil))
                }
                return answered.outcome
            }
        }
    }
#endif
