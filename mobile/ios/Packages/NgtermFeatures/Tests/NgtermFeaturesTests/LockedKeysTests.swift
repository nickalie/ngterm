import NgtermCore
import NgtermCoreFakes
import NgtermPlatform
import Testing

@testable import NgtermFeatures

/// A key the locked device would not open, and the machines that sign in with it (mobile/android's
/// `LockedKeysTest`).
@MainActor
@Suite("the keys a locked device refuses", .timeLimit(.minutes(1)))
internal struct LockedKeysTests {
    private static let unreachable = MobileError.Unreachable(reason: "the device is locked")

    private let test = TestGraph()
    private let window = ObjectIdentifier(Int.self)

    // a machine whose connect fails while the device is locked, its key asked for as the core does
    private func refused(_ id: String, keyId: String) async {
        let machine = TestGraph.machine(id: id, label: id, host: "\(id).lan", keyId: keyId)
        test.deviceVault.isLocked = true
        _ = try? test.lockedKeys.load(keyId: keyId)
        test.core.failNext("connect", with: Self.unreachable)
        await test.connections.connect(machine.core).value
        await test.settled()
        test.deviceVault.isLocked = false
    }

    private func isUnreachable(_ id: String) -> Bool {
        if case .unreachable = test.connections.link(of: id) {
            return true
        }
        return false
    }

    @Test("only a refusal to open a key is kept, until it opens or is taken")
    internal func kept() throws {
        defer { test.remove() }
        let keys = test.lockedKeys
        #expect(throws: VaultError.Missing(keyId: "gone")) { try keys.load(keyId: "gone") }
        #expect(keys.take().isEmpty)
        test.deviceVault.isLocked = true
        #expect(throws: VaultError.self) { try keys.load(keyId: "k1") }
        #expect(throws: VaultError.self) { try keys.load(keyId: "k2") }
        test.deviceVault.isLocked = false
        _ = try keys.load(keyId: "k1")
        #expect(keys.take() == ["k2"])
        #expect(keys.take().isEmpty)
    }

    @Test("the app coming to the front connects again the unreachable machines of a refused key, once")
    internal func retried() async {
        defer { test.remove() }
        let life = AppLifecycle(graph: test.graph, grace: TestGrace(), scheduler: TestScheduler())
        await refused("m1", keyId: "k1")
        test.core.failNext("connect", with: .Unreachable(reason: "no route"))
        let other = TestGraph.machine(id: "m2", label: "m2", host: "m2.lan", keyId: "k2")
        await test.connections.connect(other.core).value
        #expect(isUnreachable("m1") && isUnreachable("m2"))
        life.lifecycle.sceneEntered(window)
        await Wait.until { test.connections.link(of: "m1") == .connected }
        #expect(isUnreachable("m2"), "its key was never refused")
        #expect(test.connects() == 3)
    }

    @Test("an app that had let its connections go connects them again once they are back")
    internal func afterSuspend() async {
        defer { test.remove() }
        let life = AppLifecycle(graph: test.graph, grace: TestGrace(), scheduler: TestScheduler())
        life.lifecycle.sceneEntered(window)
        life.lifecycle.sceneLeft(window)
        #expect(life.lifecycle.isSuspended)
        await refused("m1", keyId: "k1")
        life.lifecycle.sceneEntered(window)
        await Wait.until { test.connections.link(of: "m1") == .connected }
        let methods = test.core.calls.map(\.method)
        let resumed = methods.lastIndex(of: "resume") ?? .max
        #expect(methods.lastIndex(of: "connect") ?? 0 > resumed)
    }
}
