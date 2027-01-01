import NgtermCore
import NgtermCoreFakes
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of a headless machine's sessions: the live list's banners, a session that ended and page rows, and the
/// Rename session sheet.
@MainActor
@Suite("catalog snapshots")
internal struct CatalogSnapshotTests {
    private static var sessions: [RemoteSession] {
        var api = fakeSession(id: "s1", name: "api-refactor")
        api.status = "active"
        api.context = "Split the dispatcher by command group"
        return [
            api,
            fakeSession(id: "s2", name: "nightly-build", ended: true),
            fakeSession(id: "s3", name: "release-notes", page: "file"),
            fakeSession(id: "s4", name: "dashboard", page: "url"),
            fakeSession(id: "s5", name: "shell"),
        ]
    }

    private let test = TestGraph()
    private let windows = SessionWindows()

    // m1 connected and listed with the sessions, its catalog stream in `state`
    private func listed(_ state: CatalogState) throws -> SessionsModel {
        try test.seed(TestGraph.machine(keyId: "fake-key"))
        test.connections.connect(TestGraph.machine(keyId: "fake-key").core).cancel()
        let model = SessionsModel(graph: test.graph, machineId: "m1", windows: windows)
        // the screen's first listing is the test's to tell
        model.opened()?.cancel()
        test.connections.receive(.machineState(machineId: "m1", state: .connected))
        test.connections.receive(.tree(machineId: "m1", sessions: Self.sessions, hint: nil))
        test.connections.receive(.catalog(machineId: "m1", state: state))
        return model
    }

    private func screen(_ model: SessionsModel) -> some View {
        NavigationStack {
            SessionsView(
                model: model,
                machines: MachinesModel(graph: test.graph),
                selection: nil,
                onOpen: { _ in
                    // a golden opens nothing
                    .here
                },
                onGone: ScreenSnapshot.ignore
            )
        }
        .environment(\.fixedNow, test.clock.now)
    }

    private func sheet(_ state: RenameState) -> RenameSessionSheet {
        RenameSessionSheet(machine: "build-01", state: state) { _ in
            // a golden renames nothing
        } onCancel: {
            // nor cancels
        }
    }

    @Test("the live list disconnected, over a session that ended and page rows", arguments: ScreenVariant.allCases)
    internal func disconnected(variant: ScreenVariant) throws {
        defer { test.remove() }
        let model = try listed(.disconnected(reason: "the catalog stream closed"))
        ScreenSnapshot.check(screen(model), named: "sessions-catalog-disconnected", variant: variant)
    }

    @Test("the live list connecting, and refused")
    internal func connectingAndRefused() throws {
        defer { test.remove() }
        for (name, state) in [
            ("sessions-catalog-connecting", CatalogState.connecting),
            (
                "sessions-catalog-refused",
                .refused(reason: "build-01 runs an ngterm without a catalog; a live session list needs ngterm-headless")
            ),
        ] {
            ScreenSnapshot.check(screen(try listed(state)), named: name, variant: .light)
        }
    }

    @Test("Rename session", arguments: ScreenVariant.allCases)
    internal func rename(variant: ScreenVariant) {
        let state = RenameState(sessionId: "s1", name: "api-refactor")
        ScreenSnapshot.check(sheet(state), named: "rename-session", variant: variant)
    }

    @Test("Rename session, renaming, and after a rename whose outcome is unknown")
    internal func renameStates() {
        let unknown = "build-01 did not answer Rename Session; its outcome is unknown until build-01 can be asked."
        for (name, state) in [
            ("rename-session-renaming", RenameState(sessionId: "s1", name: "api-refactor", isRunning: true)),
            ("rename-session-failed", RenameState(sessionId: "s1", name: "api-refactor", failure: unknown)),
        ] {
            ScreenSnapshot.check(sheet(state), named: name, variant: .light)
        }
    }
}
