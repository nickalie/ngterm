import Testing

/// A wait for a state the main run loop reaches on its own time, bounded so a test that never gets it fails.
@MainActor
internal enum Eventually {
    // the boot load that ran out the features tests' 10 s Wait (ios run 46879582955) also runs these suites
    private static let limitSeconds = 40
    private static let pollMilliseconds = 2

    /// Returns once `condition` holds, or records an issue after the limit with it still false.
    ///
    /// Returns the time of the last check that found `condition` false, which the state came after, or nil if the
    /// first check found it true.
    @discardableResult
    internal static func until(_ condition: () -> Bool) async -> ContinuousClock.Instant? {
        let deadline = ContinuousClock.now + .seconds(limitSeconds)
        var lastFalse: ContinuousClock.Instant?
        while true {
            let checked = ContinuousClock.now
            if condition() {
                return lastFalse
            }
            lastFalse = checked
            guard checked < deadline else {
                Issue.record("timed out waiting")
                return lastFalse
            }
            try? await Task.sleep(for: .milliseconds(pollMilliseconds))
        }
    }
}
