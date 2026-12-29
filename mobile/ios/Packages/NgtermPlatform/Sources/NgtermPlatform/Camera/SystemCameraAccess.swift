import AVFoundation
import VisionKit

/// The system's camera: VisionKit's scanner decides whether the device can scan, and iOS asks the user.
@preconcurrency
@MainActor
public struct SystemCameraAccess: CameraAccess {
    /// Whether VisionKit scans codes on this device.
    public var canScan: Bool {
        DataScannerViewController.isSupported
    }

    /// The device's camera.
    public init() {
        // nothing to keep: the system holds the permission
    }

    /// Asks iOS, which asks the user only the first time.
    public func allow() async -> Bool {
        await AVCaptureDevice.requestAccess(for: .video)
    }
}
