import NgtermCore
import NgtermFeatures
import NgtermPlatform

/// The tests' pairing codes, made up: ``code`` is for `build-02.lan`, and any other text is no code.
@MainActor
internal enum TestPairing {
    /// The text of the code.
    internal static let code = "a made-up code"
    /// The host key that the code names.
    internal static let hostKey = "SHA256:q0Gm4d1Xb7pKc2yT9wVZ5eRj8sHnLfA3uMiO6tYvB1E"
    /// What the code says about its machine.
    internal static let offer = PairingOffer(
        host: "build-02.lan",
        port: StoredMachine.sshPort,
        user: "nick",
        fingerprints: [hostKey],
        confirms: true
    )

    /// The machine paired as `id`, signing in with `keyId`.
    internal static func machine(id: String, keyId: String) -> Machine {
        Machine(id: id, label: "build-02", host: offer.host, port: offer.port, user: offer.user, keyId: keyId)
    }

    /// What `text` says about its machine: ``offer`` for ``code``, else nothing.
    internal static func read(_ text: String) -> PairingOffer? {
        text == code ? offer : nil
    }

    /// The services over `camera` that read ``code``, on an iPhone; the machines get the ids `paired-1`, `paired-2`…
    internal static func services(camera: FakeCamera) -> PairingServices {
        let made = FetchCount()
        return PairingServices(
            camera: camera,
            readCode: read,
            deviceName: "iPhone"
        ) {
            made.count += 1
            return "paired-\(made.count)"
        }
    }
}
