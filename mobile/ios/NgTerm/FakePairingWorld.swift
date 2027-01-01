#if DEBUG
    import NgtermCore
    import NgtermCoreFakes
    import NgtermFeatures
    import NgtermPlatform

    /// The fake world's machine to pair with, for the UI tests of Add machine: `build-02` at `build-02.lan`, whose
    /// made-up code the launch's clipboard holds.
    ///
    /// The pairing asks about ``hostKey``, then shows ``digits`` until the test's cue
    /// (``FakeCues/Cue/pairingConfirmed``) confirms them there; the machine then has one session, `api`. When asked,
    /// its login waits for a sign-in in the digits' place, until the user cancels. The camera is one the user doesn't
    /// let the app use.
    internal enum FakePairingWorld {
        /// A camera that the user refuses.
        private struct RefusedCamera: CameraAccess {
            var canScan: Bool {
                true
            }

            func allow() -> Bool {
                false
            }
        }

        /// The text of the code (made up).
        internal static let code = "a made-up pairing code"
        /// The machine's id in the store.
        internal static let machineId = "build-02"
        /// The host key that the code names (made up).
        internal static let hostKey = "SHA256:fAkEbU1Ld02h0sTkEyF0rUiTeStS0nLyN0tArEaLkEy00"
        /// The digits to compare.
        internal static let digits = "402718"
        private static let offer = PairingOffer(
            host: "build-02.lan",
            port: StoredMachine.sshPort,
            user: "nick",
            fingerprints: [hostKey],
            confirms: true
        )
        private static let poll: Duration = .milliseconds(100)

        /// What pairing needs of the platform, with the code read as the core reads a real one.
        @MainActor internal static var services: PairingServices {
            PairingServices(camera: RefusedCamera(), readCode: read, deviceName: "iPhone") {
                machineId
            }
        }

        /// Scripts the first pairing of `core`, which signs in with `keyId`; the digits are confirmed at `cue`.
        ///
        /// With `signsIn`, the login asks for a sign-in that never lands.
        @MainActor
        internal static func script(
            _ core: FakeMobileCore,
            keyId: String,
            signsIn: Bool,
            cue: @escaping @Sendable (FakeCues.Cue) async -> Void
        ) {
            core.sessions[machineId] = [fakeSession(id: "api", name: "api")]
            core.pairingOutcomes[machineId] = .paired(
                machine: Machine(
                    id: machineId,
                    label: machineId,
                    host: offer.host,
                    port: offer.port,
                    user: offer.user,
                    keyId: keyId
                )
            )
            let gate = core.hold("pair")
            Task {
                await gate.reached()
                core.emit(.hostKeyUnknown(machineId: machineId, fingerprint: hostKey))
                while !core.calls.contains(where: { $0.method == "answerHostKey" }) {
                    try? await Task.sleep(for: poll)
                }
                if signsIn {
                    let asked = FakeSignIn.tailscale
                    core.emit(.signInRequested(machineId: machineId, message: asked.message, url: asked.url))
                    return
                }
                core.emit(.pairing(machineId: machineId, step: .confirming(digits: digits)))
                await cue(.pairingConfirmed)
                gate.open()
            }
        }

        private static func read(_ text: String) -> PairingOffer? {
            text == code ? offer : nil
        }
    }
#endif
