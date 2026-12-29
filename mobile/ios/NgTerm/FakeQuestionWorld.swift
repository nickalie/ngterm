#if DEBUG
    import NgtermCore
    import NgtermCoreFakes
    import NgtermPlatform

    /// The fake world's machine whose session holds a question, for the UI test of a question answered from a list.
    ///
    /// `desk-01` at `desk.lan` (connecting at once), with `docs-site`, whose agent asks where to deploy, and `api`,
    /// which is idle. The first answer gets no reply, the next one is taken.
    internal enum FakeQuestionWorld {
        /// The machine's id in the store.
        internal static let machineId = "desk"
        /// The question.
        internal static let title = "Where should it go?"
        private static let ask = RemoteAsk(
            id: "stage",
            title: title,
            message: nil,
            buttons: [
                RemoteAskButton(id: "deploy", label: "Deploy", hotkey: nil),
                RemoteAskButton(id: "no", label: "Not now", hotkey: nil),
            ],
            defaultId: "deploy",
            destructiveId: nil,
            cancelId: "no",
            style: "terminal",
            align: "right",
            width: nil,
            pane: nil,
            input: RemoteAskInput(multiline: false, value: "", placeholder: "Stage"),
            choices: nil
        )

        /// Saves the machine in `machines`, signing in with `keyId`, with its sessions on `core`.
        @MainActor
        internal static func seed(_ machines: MachineStore, core: FakeMobileCore, keyId: String) {
            let machine = StoredMachine(
                id: machineId,
                label: "desk-01",
                host: "desk.lan",
                port: StoredMachine.sshPort,
                user: "nick",
                keyId: keyId
            )
            try? machines.save(machine)
            var asking = fakeSession(id: "docs-site")
            asking.question = HeldQuestion(
                ask: ask,
                paneId: "P1",
                expiresMs: nil,
                context: "The tests passed on main."
            )
            core.sessions[machineId] = [asking, fakeSession(id: "api")]
            core.questionOutcomes = [.unanswered]
        }
    }
#endif
