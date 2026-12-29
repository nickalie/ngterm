import NgtermPlatform

/// A camera whose user allows the app to use it, or not, as a test says.
@MainActor
internal final class FakeCamera: CameraAccess {
    internal var canScan = true
    /// What the user answers iOS.
    internal var isAllowed = true
    /// How many times the app asked.
    internal private(set) var asked = 0

    internal func allow() -> Bool {
        asked += 1
        return isAllowed
    }

    deinit {
        // nothing to release
    }
}
