/// How the pairing page uses the camera.
internal enum CameraUse {
    /// The device has none that scans.
    case absent
    /// It couldn't be opened.
    case failed
    /// Not now.
    case off
    /// The user doesn't let the app use it.
    case refused
    /// It scans.
    case scanning
}
