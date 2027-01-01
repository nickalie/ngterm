/// The device's camera as the pairing's scan uses it: the system's (``SystemCameraAccess``) in the app, a fake in its
/// tests.
@preconcurrency
@MainActor
public protocol CameraAccess {
    /// Whether the device has a camera the system's code scanner works with; the simulators have none.
    var canScan: Bool { get }

    /// Whether the app may use the camera, asking the user the first time.
    func allow() async -> Bool
}
