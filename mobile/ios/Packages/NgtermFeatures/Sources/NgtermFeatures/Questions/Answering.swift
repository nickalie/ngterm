/// Where the answer to an open question stands (mobile/android's `Answering`).
public enum Answering: Hashable, Sendable {
    /// It waits for the user's answer.
    case open
    /// The question is over: answered elsewhere, handed back to its terminal or out of time.
    ///
    /// When it `isUnconfirmed`, an answer went before that got no reply, and it may have been the one.
    case over(isUnconfirmed: Bool)
    /// An answer is on its way.
    case sending
    /// The machine did not say that it took the last answer, which can go once more; `reason` is its words, if any.
    case unsent(reason: String?)

    /// Whether an answer can go now.
    public var takesAnswer: Bool {
        switch self {
        case .open, .unsent:
            true

        case .over, .sending:
            false
        }
    }
}
