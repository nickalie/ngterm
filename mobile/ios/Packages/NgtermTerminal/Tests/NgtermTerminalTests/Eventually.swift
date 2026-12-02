/// A wait for a state the main run loop reaches on its own time, bounded so a test that never gets it fails.
@MainActor
internal enum Eventually {
    private static let limitSeconds = 10
    private static let pollMilliseconds = 2

    /// Returns once `condition` holds, or after the limit with it still false.
    internal static func until(_ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(limitSeconds)
        while !condition(), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(pollMilliseconds))
        }
    }
}
