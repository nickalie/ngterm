#if DEBUG
    import NgtermCore
    import NgtermCoreFakes
    import NgtermPlatform

    /// The fake world's headless machine whose catalog is refused, for the UI test of the refused banner.
    ///
    /// `edge-01` at `edge.lan` (connecting at once), with one session `build`. A real origin refuses only when its
    /// ngterm has no catalog, which the e2e machine always has.
    ///
    /// When the machine connects, its catalog is refused with the core's words, the host's case kept.
    internal enum FakeCatalogWorld {
        /// The machine's id in the store.
        internal static let machineId = "edge"
        /// The machine's label: the refusal starts with it.
        internal static let label = "edge-01"
        /// What the core says when the machine's ngterm has no catalog (catalog.rs `version_refusal`).
        internal static let refusal =
            "edge-01 runs an ngterm without a catalog; a live session list needs ngterm-headless"
        private static let poll: Duration = .milliseconds(100)

        /// Saves the machine in `machines`, signing in with `keyId`, and has `core` refuse its catalog once it
        /// connects.
        @MainActor
        internal static func seed(_ machines: MachineStore, core: FakeMobileCore, keyId: String) {
            let machine = StoredMachine(
                id: machineId,
                label: label,
                host: "edge.lan",
                port: StoredMachine.sshPort,
                user: "nick",
                keyId: keyId
            )
            try? machines.save(machine)
            core.sessions[machineId] = [fakeSession(id: "build")]
            Task {
                while !core.connected.contains(machineId) {
                    try? await Task.sleep(for: poll)
                }
                core.emit(.catalog(machineId: machineId, state: .refused(reason: refusal)))
            }
        }
    }
#endif
