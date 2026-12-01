#if DEBUG
    import NgtermCoreFakes

    /// The listings of sessions the fake world holds until its cue (``FakeCues/Cue/listingLands``): a gate for each
    /// listing so far, and one for the next.
    @MainActor
    internal final class HeldListings {
        private let core: FakeMobileCore
        private var gates: [FakeGate<Void>]

        /// Whether the cue has come: every held listing went on, and none is held any more.
        internal private(set) var hasLanded = false

        /// The gate the next listing waits at.
        internal var latest: FakeGate<Void> {
            gates[gates.count - 1]
        }

        /// Holds the next listing of `core`.
        internal init(core: FakeMobileCore) {
            self.core = core
            gates = [core.hold("listSessions")]
        }

        /// Holds the listing after the one ``latest`` took, until the cue has come.
        internal func holdNext() {
            guard !hasLanded else {
                return
            }
            gates.append(core.hold("listSessions"))
        }

        /// Lets every held listing go on, and the next one too.
        internal func land() {
            hasLanded = true
            for gate in gates {
                gate.open()
            }
        }

        deinit {
            // nothing to release: the gates go with the fake core
        }
    }
#endif
