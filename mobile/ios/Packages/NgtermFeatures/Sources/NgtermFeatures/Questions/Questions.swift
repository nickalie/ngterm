import Foundation
import NgtermCore
import Observation

/// The held question a window opened from a list, answered without its pane (mobile/android's `Questions`).
///
/// One answer goes at a time, and none once the question is over: its machine no longer lists it, or its time is up. An
/// answer with no reply can go again, as the machine takes only one. Closing the question answers nothing: it stays
/// held on its machine.
@preconcurrency
@MainActor
@Observable
public final class Questions {
    private var shown: ShownQuestion?
    @ObservationIgnored private let connections: Connections

    /// The question on screen, if any.
    public var open: ShownQuestion? {
        guard var question = shown else {
            return nil
        }
        question.answering = standing(of: question)
        return question
    }

    /// The questions that the machines of `connections` hold.
    public init(connections: Connections) {
        self.connections = connections
    }

    /// Opens the question that `session` on the machine `machineId` holds; nothing opens when it holds none.
    public func show(machineId: String, session: RemoteSession) {
        guard let held = session.question else {
            return
        }
        let key = SessionKey(machineId: machineId, sessionId: session.id)
        shown = ShownQuestion(key: key, sessionName: session.name, held: held)
    }

    /// Closes the question; it stays held on its machine.
    public func close() {
        shown = nil
    }

    /// Keeps `draft` as what the user typed or picked for the question `questionId`, while it is open.
    public func keep(_ draft: AskDraft, of questionId: String) {
        if shown?.id == questionId {
            shown?.draft = draft
        }
    }

    /// Sends `reply` as the open question's answer, unless one is on its way or the question is over.
    @discardableResult
    public func answer(_ reply: AskReply) -> Task<Void, Never>? {
        guard let question = open, question.answering.takesAnswer else {
            return nil
        }
        // an earlier answer had no reply, so it may be the one that ends the question
        let isLost = question.answering != .open
        guard !isExpired(question) else {
            became(.over(isUnconfirmed: isLost), question)
            return nil
        }
        became(.sending, question)
        return Task {
            switch await send(reply, to: question) {
            case .accepted:
                if shown?.id == question.id {
                    shown = nil
                }

            case .ended:
                became(.over(isUnconfirmed: isLost), question)

            case .unanswered:
                became(.unsent(reason: nil), question)

            case .failed(let reason):
                became(.unsent(reason: reason), question)
            }
        }
    }

    private func isExpired(_ question: ShownQuestion) -> Bool {
        question.held.expiresMs.map { connections.clock().epochMilliseconds >= $0 } ?? false
    }

    private func send(_ reply: AskReply, to question: ShownQuestion) async -> QuestionOutcome {
        do {
            return try await connections.core.answerQuestion(
                machineId: question.key.machineId,
                paneId: question.held.paneId,
                questionId: question.id,
                answer: reply
            )
        } catch let error as MobileError {
            return .failed(reason: error.reason)
        } catch {
            return .unanswered
        }
    }

    // a machine that is out of reach says nothing about its questions
    private func standing(of question: ShownQuestion) -> Answering {
        let now = question.answering
        guard now.takesAnswer, let listing = connections.trees[question.key.machineId] else {
            return now
        }
        let isListed = listing.contains { session in
            session.id == question.key.sessionId && session.question?.ask.id == question.id
        }
        return isListed ? now : .over(isUnconfirmed: now != .open)
    }

    private func became(_ answering: Answering, _ question: ShownQuestion) {
        if shown?.id == question.id {
            shown?.answering = answering
        }
    }

    deinit {
        // nothing to release: a send under way holds the question's window no longer than its answer
    }
}
