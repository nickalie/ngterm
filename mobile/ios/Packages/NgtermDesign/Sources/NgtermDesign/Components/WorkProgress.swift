/// What a session's program shows of its work (its OSC 9;4 progress).
public struct WorkProgress: Hashable, Sendable {
    /// How the work goes.
    public enum State: Hashable, Sendable {
        /// It stopped with an error.
        case failed
        /// It is paused.
        case paused
        /// It goes on.
        case working
    }

    /// How the work goes.
    public let state: State
    /// How much is done, from 0 to 100; `nil` when the program doesn't say.
    public let percent: Int?

    /// Work in `state` with `percent` done, when that is known.
    public init(_ state: State, percent: Int? = nil) {
        self.state = state
        self.percent = percent
    }
}
