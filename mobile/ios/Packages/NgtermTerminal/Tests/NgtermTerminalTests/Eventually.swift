import Testing

/// A wait for a state the main run loop reaches on its own time, bounded so a test that never gets it fails.
@MainActor
internal enum Eventually {
    // the boot load that ran out the features tests' 10 s Wait (ios run 46879582955) also runs these suites
    private static let limitSeconds = 40
    private static let pollMilliseconds = 2

    /// Returns once `condition` holds, or records an issue after the limit with it still false.
    internal static func until(_ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(limitSeconds)
        while !condition() {
            guard ContinuousClock.now < deadline else {
                Issue.record("timed out waiting")
                return
            }
            try? await Task.sleep(for: .milliseconds(pollMilliseconds))
        }
    }
}
