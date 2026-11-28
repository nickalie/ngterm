#if DEBUG
    import NgtermCore
    import NgtermCoreFakes
    import NgtermPlatform

    /// The fake world's headless machine with ended sessions, for the UI test of an ended row whose server scratch
    /// runs: `vault-01` at `vault.lan` (connecting at once), whose catalog is connected.
    ///
    /// It lists `kept`, ended with its server scratch `S1` still running; `gone`, ended with no scratch; and `work`,
    /// live. An attach of `kept` says its layout holds the scratch alone, as the core lays it out, and the scratch's
    /// screen names it on its first line ("S1 ready"). A real machine cannot give this state: the loss of its
    /// live-session server ends the scratch too.
    internal enum FakeEndedScratchWorld {
        /// The machine's id in the store.
        internal static let machineId = "vault"
        /// The ended session whose scratch runs.
        internal static let keptId = "kept"
        /// Its scratch's pane.
        internal static let scratchId = "S1"
        private static let poll: Duration = .milliseconds(100)

        /// Saves the machine in `machines`, signing in with `keyId`, and gives `core` its sessions; once it connects,
        /// its catalog is connected.
        @MainActor
        internal static func seed(_ machines: MachineStore, core: FakeMobileCore, keyId: String) {
            let machine = StoredMachine(
                id: machineId,
                label: "vault-01",
                host: "vault.lan",
                port: StoredMachine.sshPort,
                user: "nick",
                keyId: keyId
            )
            try? machines.save(machine)
            core.sessions[machineId] = [
                fakeSession(id: keptId, name: keptId, paneCount: 0, ended: true, scratch: scratchId),
                fakeSession(id: "gone", name: "gone", paneCount: 0, ended: true),
                fakeSession(id: "work", name: "work"),
            ]
            core.panes[keptId] = [scratchId]
            let layout = RemoteLayout(panes: [scratchId], primary: scratchId, axis: nil, shown: false)
            core.attachEvents[keptId] = [
                .sessionConnection(machineId: machineId, sessionId: keptId, state: .connected),
                .sessionLayout(machineId: machineId, sessionId: keptId, layout: layout),
                .paneLead(
                    pane: PaneRef(machineId: machineId, sessionId: keptId, paneId: scratchId),
                    role: .leader,
                    covered: false
                ),
            ]
            let others = core.paneFactory
            core.paneFactory = { [weak core] machine, sessionId, paneId, size in
                guard machine == machineId else {
                    return others(machine, sessionId, paneId, size)
                }
                let echo = FakeEcho(PaneRef(machineId: machineId, sessionId: sessionId, paneId: paneId), core: core)
                let pane = FakePane(paneId: paneId) { since in echo.frames(since: since) }
                pane.onInput = { input in echo.take(input) }
                return pane
            }
            Task {
                while !core.connected.contains(machineId) {
                    try? await Task.sleep(for: poll)
                }
                core.emit(.catalog(machineId: machineId, state: .connected))
            }
        }
    }
#endif
