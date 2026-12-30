import Foundation
import NgtermCore
import NgtermPlatform
import UIKit

/// What pairing with a machine needs beside the core: the camera, the reader of codes, the name this device goes by,
/// and the id each paired machine gets.
@preconcurrency
@MainActor
public struct PairingServices {
    /// The camera a code is scanned with.
    public let camera: any CameraAccess
    /// Reads a scanned or pasted text; `nil` for one that is no pairing code.
    public let readCode: @MainActor (String) -> PairingOffer?
    /// The device's own name, for a user who gives it none.
    public let deviceName: String
    /// Makes the id of a machine being paired.
    public let makeMachineId: @MainActor () -> String

    /// The device's camera and model, the core's reader, and an id of its own for each machine.
    public init() {
        self.init(
            camera: SystemCameraAccess(),
            readCode: readPairingCode,
            deviceName: PhoneName.ofModel(UIDevice.current.model)
        ) {
            UUID().uuidString
        }
    }

    /// The services given (a test's, the fake world's).
    @preconcurrency
    public init(
        camera: any CameraAccess,
        readCode: @escaping @MainActor (String) -> PairingOffer?,
        deviceName: String,
        makeMachineId: @escaping @MainActor () -> String
    ) {
        self.camera = camera
        self.readCode = readCode
        self.deviceName = deviceName
        self.makeMachineId = makeMachineId
    }
}
