import NgtermCore
import NgtermCoreFakes
import NgtermPlatform
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of the Machines list in each state, and of its form.
@MainActor
@Suite("machines snapshots")
internal struct MachinesSnapshotTests {
    private static var sessions: [RemoteSession] {
        var waiting = fakeSession(id: "s1", name: "docs-site")
        waiting.status = "blocked"
        var working = fakeSession(id: "s2", name: "api-refactor")
        working.status = "active"
        var alsoWaiting = fakeSession(id: "s3", name: "release")
        alsoWaiting.status = "blocked"
        return [waiting, working, alsoWaiting, fakeSession(id: "s4", name: "shell")]
    }

    private let test = TestGraph()

    private func machine(_ id: String, _ label: String, host: String, port: UInt16 = 22) -> StoredMachine {
        StoredMachine(id: id, label: label, host: host, port: port, user: "nick", keyId: "fake-key")
    }

    // every link a machine can have, each told the connections as the core would tell them
    private func everyLink() throws -> MachinesModel {
        let connections = test.connections
        let machines = [
            machine("connected", "build-01", host: "build-01.lan"),
            machine("idle", "studio", host: "studio.lan"),
            machine("offline", "", host: "10.0.0.7", port: 2_222),
            machine("reconnecting", "nas", host: "nas.lan"),
            machine("unreachable", "pi", host: "pi.local"),
            machine("changed", "edge", host: "edge.example"),
        ]
        for machine in machines {
            try test.seed(machine)
        }
        // the core tells only of machines the app connects (the connections drop the rest); the connects themselves
        // never run before the golden is taken
        for machine in machines where machine.id != "offline" {
            connections.connect(machine.core).cancel()
        }
        connections.receive(.machineState(machineId: "connected", state: .connected))
        connections.receive(.tree(machineId: "connected", sessions: Self.sessions, hint: nil))
        connections.receive(.machineState(machineId: "idle", state: .connected))
        connections.receive(.tree(machineId: "idle", sessions: [], hint: nil))
        // the countdown is told from the test's clock (screen(_:)): a retry 5 s off
        connections.receive(.machineState(machineId: "reconnecting", state: .reconnecting(nextInMs: 5_000)))
        connections.receive(
            .machineState(machineId: "unreachable", state: .unreachable(reason: "the machine refused the connection"))
        )
        connections.receive(.hostKeyChanged(machineId: "changed", pinned: "SHA256:old", offered: "SHA256:new"))
        return MachinesModel(graph: test.graph)
    }

    private func screen(_ model: MachinesModel) -> some View {
        NavigationStack {
            MachinesView(model: model, selection: nil) { _ in
                // a golden opens nothing
            }
            .navigationTitle("Machines")
        }
        .environment(\.fixedNow, test.clock.now)
    }

    @Test("an agterm machine's badge after its address, beside an ngterm one", arguments: ScreenVariant.allCases)
    internal func agterm(variant: ScreenVariant) throws {
        defer { test.remove() }
        let connections = test.connections
        let machines = [
            machine("connected", "build-01", host: "build-01.lan"),
            machine("agterm", "studio", host: "studio.lan"),
        ]
        for machine in machines {
            try test.seed(machine)
            connections.connect(machine.core).cancel()
            connections.receive(.machineState(machineId: machine.id, state: .connected))
        }
        connections.receive(.tree(machineId: "connected", sessions: Self.sessions, hint: nil))
        let agterm = Self.sessions.prefix(2).map { session in
            var marked = session
            marked.peer = .agterm
            return marked
        }
        connections.receive(.tree(machineId: "agterm", sessions: agterm, hint: nil))
        ScreenSnapshot.check(screen(MachinesModel(graph: test.graph)), named: "machines-agterm", variant: variant)
    }

    @Test("the sessions that need the user, above the machines", arguments: ScreenVariant.allCases)
    internal func needsYou(variant: ScreenVariant) throws {
        defer { test.remove() }
        let build = machine("connected", "build-01", host: "build-01.lan")
        try test.seed(build)
        test.connections.connect(build.core).cancel()
        test.connections.receive(.machineState(machineId: build.id, state: .connected))
        var asking = TestQuestions.plain(expiresMs: nil)
        asking.windowName = "Work"
        var blocked = fakeSession(id: "s2", name: "release", parent: "s1")
        blocked.status = "blocked"
        test.connections.receive(
            .tree(machineId: build.id, sessions: [asking, blocked, fakeSession(id: "s3", name: "shell")], hint: nil)
        )
        let list = NavigationStack {
            MachinesView(model: MachinesModel(graph: test.graph), selection: nil) { _ in
                // a golden opens nothing
            }
            .needsYou { _ in
                // nor reaches a session
            }
            .navigationTitle("Machines")
        }
        ScreenSnapshot.check(list, named: "machines-needs-you", variant: variant)
    }

    @Test("no machines yet", arguments: ScreenVariant.allCases)
    internal func empty(variant: ScreenVariant) {
        defer { test.remove() }
        ScreenSnapshot.check(screen(MachinesModel(graph: test.graph)), named: "machines-empty", variant: variant)
    }

    @Test("a machine in each state", arguments: ScreenVariant.allCases)
    internal func states(variant: ScreenVariant) throws {
        defer { test.remove() }
        ScreenSnapshot.check(screen(try everyLink()), named: "machines", variant: variant)
    }

    @Test("connecting, asking about a host key, and waiting for a sign-in")
    internal func asking() throws {
        defer { test.remove() }
        try test.seed(machine("connecting", "build-01", host: "build-01.lan"))
        try test.seed(machine("asking", "studio", host: "studio.lan"))
        try test.seed(machine("signing", "signin", host: "signin.lan"))
        let model = MachinesModel(graph: test.graph)
        // the core tells only of machines the app connects; the connects never run before the golden is taken
        for machine in test.graph.machines.machines {
            test.connections.connect(machine.core).cancel()
        }
        test.connections.receive(.hostKeyUnknown(machineId: "asking", fingerprint: "SHA256:new"))
        let tailscale = FakeSignIn.tailscale
        test.connections.receive(.signInRequested(machineId: "signing", message: tailscale.message, url: tailscale.url))
        ScreenSnapshot.check(screen(model), named: "machines-asking", variant: .light)
    }

    @Test("offline, with a removal to undo and a change that failed")
    internal func notices() throws {
        defer { test.remove() }
        let model = try everyLink()
        test.graph.network.start()
        test.path.send(NetworkPath(isSatisfied: false, interfaces: []))
        model.remove(machineId: "idle")
        model.failure = "The machine couldn't be saved: the store could not be written: the disk is full"
        ScreenSnapshot.check(screen(model), named: "machines-notices", variant: .light)
    }

    @Test("no machines while offline")
    internal func emptyOffline() {
        defer { test.remove() }
        test.graph.network.start()
        test.path.send(NetworkPath(isSatisfied: false, interfaces: []))
        ScreenSnapshot.check(screen(MachinesModel(graph: test.graph)), named: "machines-empty-offline", variant: .light)
    }

    @Test(
        "the sidebar: attached sessions under their machine, the shown one marked, on the live clock",
        arguments: ScreenVariant.allCases
    )
    internal func sidebar(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let build = machine("m1", "build-01", host: "build-01.lan")
        try test.seed(build)
        try test.seed(machine("m2", "studio", host: "studio.lan"))
        test.core.sessions["m1"] = Self.sessions
        await test.connections.connect(build.core).value
        await test.settled()
        try await test.connections.attach(machineId: "m1", sessionId: "s1")
        try await test.connections.attach(machineId: "m1", sessionId: "s4")
        // told from the test's clock, long past: on the live clock (no fixed time) its retry is due
        let nas = machine("m3", "nas", host: "nas.lan")
        try test.seed(nas)
        test.connections.connect(nas.core).cancel()
        test.connections.receive(.machineState(machineId: "m3", state: .reconnecting(nextInMs: 5_000)))
        let model = MachinesModel(graph: test.graph)
        let view = NavigationStack {
            MachinesView(model: model, selection: "m1") { _ in
                // a golden opens nothing
            }
            .attachedSessions(shown: SessionKey(machineId: "m1", sessionId: "s4")) { _ in
                // a golden opens nothing
            }
            .navigationTitle("Machines")
        }
        ScreenSnapshot.check(view, named: "machines-sidebar", variant: variant)
    }

    @Test(
        "the sidebar's tree: a companion under its attached parent, one whose parent isn't attached unnested",
        arguments: ScreenVariant.allCases
    )
    internal func sidebarTree(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let build = machine("m1", "build-01", host: "build-01.lan")
        try test.seed(build)
        var review = fakeSession(id: "s5", name: "api review", parent: "s2")
        review.status = "blocked"
        test.core.sessions["m1"] = Self.sessions + [review, fakeSession(id: "s6", name: "docs proof", parent: "s1")]
        await test.connections.connect(build.core).value
        await test.settled()
        for sessionId in ["s6", "s5", "s2"] {
            try await test.connections.attach(machineId: "m1", sessionId: sessionId)
        }
        let model = MachinesModel(graph: test.graph)
        let view = NavigationStack {
            MachinesView(model: model, selection: "m1") { _ in
                // a golden opens nothing
            }
            .attachedSessions(shown: SessionKey(machineId: "m1", sessionId: "s5")) { _ in
                // a golden opens nothing
            }
            .navigationTitle("Machines")
        }
        ScreenSnapshot.check(view, named: "machines-sidebar-tree", variant: variant)
    }

    @Test("Add machine, Save tried with problems, the timeout naming Settings'", arguments: ScreenVariant.allCases)
    internal func addForm(variant: ScreenVariant) async throws {
        defer { test.remove() }
        _ = try await test.seedKey()
        try test.graph.settings.update { $0.connectTimeout = 25 }
        let model = MachinesModel(graph: test.graph)
        ScreenSnapshot.check(
            MachineFormView(model: model, target: .add, showsProblems: true),
            named: "form-add",
            variant: variant
        )
    }

    @Test(
        "Edit machine, with its own connect timeout, its pinned host key and two keys to choose from",
        arguments: ScreenVariant.allCases
    )
    internal func editForm(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let key = try await test.seedKey()
        _ = try await test.graph.keys.rotate()
        try test.seed(
            StoredMachine(
                id: "m1",
                label: "build-01",
                host: "build-01.lan",
                port: 22,
                user: "nick",
                keyId: key.id,
                connectTimeout: 45
            )
        )
        test.pins.set(machineId: "m1", fingerprint: "SHA256:q0Gm4d1Xb7pKc2yT9wVZ5eRj8sHnLfA3uMiO6tYvB1E")
        let model = MachinesModel(graph: test.graph)
        ScreenSnapshot.check(
            MachineFormView(model: model, target: .edit("m1"), showsProblems: false),
            named: "form-edit",
            variant: variant
        )
    }
}
