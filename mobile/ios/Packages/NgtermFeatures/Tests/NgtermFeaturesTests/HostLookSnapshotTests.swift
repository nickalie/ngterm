import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// Goldens of the session view in the look of a machine on the other side than the app: a light machine in the dark
/// app, and a dark one in the light app (mobile/android's `SessionScreenshotTest`, its `host_` pictures).
@MainActor
@Suite("session snapshots in a machine's look")
internal struct HostLookSnapshotTests {
    private static let shots: [(ScaffoldShot, HostLook)] = [
        (ScaffoldShot(device: .phone, isDark: true, isAccessibility: false), FakeHostLook.light),
        (ScaffoldShot(device: .phone, isDark: false, isAccessibility: false), FakeHostLook.dark),
        (ScaffoldShot(device: .tablet, isDark: true, isAccessibility: false), FakeHostLook.light),
        (ScaffoldShot(device: .tablet, isDark: false, isAccessibility: false), FakeHostLook.dark),
    ]

    private let world = SessionWorld()

    // the session streaming `layout`, its panes shown and drawing in the colors the view gives them
    private func live(_ layout: RemoteLayout) async throws {
        world.drawInGivenColors()
        try await world.attach()
        await world.stream(layout)
        for paneId in layout.panes {
            await world.show(paneId)
        }
        await world.emit(.sessionContext(machineId: "m1", sessionId: "s1", context: "Fix the parser"))
    }

    private func check(named name: String) async {
        for (shot, look) in Self.shots {
            await world.emit(.sessionLook(machineId: "m1", sessionId: "s1", look: look))
            await SessionShot.check(world, named: name, shot: shot, hasTerminals: true)
        }
    }

    @Test("two panes: the bars, the gutters and the focus bar around the machine's ground")
    internal func split() async throws {
        defer { world.remove() }
        try await live(SessionWorld.split("vertical"))
        world.graph.panes.select("P2", of: SessionWorld.key)
        await check(named: "host-split")
    }

    @Test("a follower's cover over the machine's ground")
    internal func follower() async throws {
        defer { world.remove() }
        try await live(SessionWorld.layout(["P1"], axis: nil, shown: true))
        await world.emit(.paneLead(pane: SessionWorld.pane("P1"), role: .follower, covered: true))
        await check(named: "host-follower")
    }

    @Test("the last screen of a lost link still reads under its scrim, and the panel over it")
    internal func reconnecting() async throws {
        defer { world.remove() }
        try await live(SessionWorld.layout(["P1"], axis: nil, shown: true))
        await world.emit(
            .paneEnded(pane: SessionWorld.pane("P1"), end: .lost(reason: "the link went")),
            .paneNotice(
                pane: SessionWorld.pane("P1"),
                notice: .reconnecting(reason: "the machine did not answer in time")
            )
        )
        await check(named: "host-reconnecting")
    }
}
