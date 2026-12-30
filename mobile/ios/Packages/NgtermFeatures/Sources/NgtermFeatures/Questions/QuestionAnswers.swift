import NgtermCore
import Observation

/// Where the user's answers to the held questions stand, by the question's id, for all the app's windows.
///
/// A question closed and opened again, in another window or from another entry of the same machine, is where its answer
/// left it, so a second answer can't go while one is on its way.
@preconcurrency
@MainActor
@Observable
public final class QuestionAnswers {
    /// Where one answer stands; when it `isUnconfirmed`, one got no reply and may be the one that ended the question.
    internal struct Standing: Hashable {
        internal var answering = Answering.open
        internal var isUnconfirmed = false
    }

    private var standings: [String: Standing] = [:]

    /// No question answered yet.
    public init() {
        // nothing to set: the first answer fills it
    }

    /// Where the answer to the question `id` stands.
    internal func standing(of id: String) -> Standing {
        standings[id] ?? Standing()
    }

    /// An answer to the question `id` goes to its machine.
    internal func sends(_ id: String) {
        standings[id, default: Standing()].answering = .sending
    }

    /// The answer to the question `id` ended as `outcome`.
    internal func ended(_ id: String, as outcome: QuestionOutcome) {
        switch outcome {
        case .accepted:
            standings[id] = Standing(answering: .accepted)

        case .ended:
            standings[id, default: Standing()].answering = .over

        case .unanswered:
            standings[id] = Standing(answering: .unsent(reason: nil), isUnconfirmed: true)

        case .failed(let reason):
            standings[id, default: Standing()].answering = .unsent(reason: reason)
        }
    }

    deinit {
        // nothing to release
    }
}
