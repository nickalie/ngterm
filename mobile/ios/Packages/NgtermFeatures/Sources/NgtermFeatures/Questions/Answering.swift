/// Where the answer to a held question stands (mobile/android's `Answering`).
public enum Answering: Hashable, Sendable {
    /// The machine took the answer.
    case accepted
    /// It waits for the user's answer.
    case open
    /// The question ended without an accepted answer: answered elsewhere, handed back to its terminal or out of time.
    case over
    /// An answer is on its way.
    case sending
    /// The last answer failed, for `reason`, or got no reply (`nil`): it can go once more.
    case unsent(reason: String?)

    /// Whether an answer can go now.
    public var takesAnswer: Bool {
        switch self {
        case .open, .unsent:
            true

        case .accepted, .over, .sending:
            false
        }
    }
}
