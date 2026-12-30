import NgtermCore

/// A question an agent's session holds, open in the app: whose it is, the question, what the user typed or picked, and
/// where its answer stands (mobile/android's `ShownQuestion`).
public struct ShownQuestion: Hashable, Sendable, Identifiable {
    /// The session that holds it.
    public let key: SessionKey
    /// The session's name.
    public let sessionName: String
    /// The question.
    public let held: HeldQuestion
    /// The user's unsubmitted answer.
    public var draft: AskDraft
    /// Where the answer stands.
    public var answering = Answering.open
    /// Whether an answer got no reply, so it may be the one that ended the question.
    public var isUnconfirmed = false

    /// The question's own id.
    public var id: String {
        held.ask.id
    }

    /// The question `held` by the session `key`, named `sessionName`, with nothing answered yet.
    public init(key: SessionKey, sessionName: String, held: HeldQuestion) {
        self.key = key
        self.sessionName = sessionName
        self.held = held
        draft = AskDraft(held.ask)
    }
}
