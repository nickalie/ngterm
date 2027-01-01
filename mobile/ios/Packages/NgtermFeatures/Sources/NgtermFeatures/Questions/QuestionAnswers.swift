import NgtermCore
import Observation

/// The user's answers to the held questions, by the question's id, for all the app's windows: what is typed or picked,
/// and where the answer stands.
///
/// A question closed and opened again, in another window or from another entry of the same machine, is as the user and
/// its answer left it, so a second answer can't go while one is on its way, and one that failed goes again as it was.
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
    private var drafts: [String: AskDraft] = [:]

    /// No question answered yet.
    public init() {
        // nothing to set: the first answer fills it
    }

    /// Where the answer to the question `id` stands.
    internal func standing(of id: String) -> Standing {
        standings[id] ?? Standing()
    }

    /// The answer to the question `ask` that the user has not sent yet: as they left it, or a new one.
    internal func draft(of ask: RemoteAsk) -> AskDraft {
        drafts[ask.id] ?? AskDraft(ask)
    }

    /// Keeps `draft` as what the user typed or picked for the question `id`, until its machine takes an answer.
    internal func keep(_ draft: AskDraft, of id: String) {
        drafts[id] = draft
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
            drafts[id] = nil

        case .ended:
            standings[id, default: Standing()].answering = .over
            drafts[id] = nil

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
