import NgtermCore
import NgtermCoreFakes
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of Add machine by a pairing code: the code's page and what can be wrong on it, the camera, the pairing
/// under way, its host key's question, the digits, and the ends.
@MainActor
@Suite("pairing snapshots")
internal struct PairingSnapshotTests {
    private let test = TestGraph()

    // the sheet in front of the user, its screen captured or not
    private func sheet(_ model: PairingModel, captured: Bool = false) -> some View {
        PairingView(model: model, onManual: ScreenSnapshot.ignore) { _ in
            // a golden opens nothing
        } onClose: {
            // a golden closes nothing
        }
        .environment(\.scenePhase, .active)
        .environment(\.isSceneCaptured, captured)
    }

    // the scan's page with an icon in place of the camera's picture
    private func scanPage(_ model: PairingModel, refusal: PairingRefusal) -> some View {
        PairingScanPage(model: model, refusal: refusal, onManual: ScreenSnapshot.ignore) {
            Image(systemName: "qrcode")
                .font(.largeTitle)
                .foregroundStyle(.secondary)
        }
    }

    private func ready() async throws -> PairingModel {
        _ = try await test.seedKey()
        return PairingModel(graph: test.graph)
    }

    // a pairing held at `step`
    private func paired(to step: PairingStep) async throws -> (PairingModel, FakeGate<Void>) {
        let model = try await ready()
        test.core.pairingSteps["paired-1"] = [step]
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await Wait.until { model.stage == .running(offer: TestPairing.offer, step: step, question: nil) }
        await gate.reached()
        await test.settled()
        return (model, gate)
    }

    // a pairing that ended as `outcome`
    private func ended(_ outcome: PairingOutcome) async throws -> PairingModel {
        let model = try await ready()
        test.core.pairingOutcomes["paired-1"] = outcome
        model.take(TestPairing.code)
        await Wait.until { !model.isPairing }
        return model
    }

    @Test("where to get a code and the ways to give it", arguments: ScreenVariant.allCases)
    internal func code(variant: ScreenVariant) async throws {
        defer { test.remove() }
        ScreenSnapshot.check(sheet(try await ready()), named: "pairing-code", variant: variant)
    }

    @Test("a text that is no code, a camera the user refused, and two keys", arguments: ScreenVariant.allCases)
    internal func problems(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let model = try await ready()
        _ = try await test.graph.keys.rotate()
        test.camera.isAllowed = false
        await model.scan()
        model.take("https://example.com")
        ScreenSnapshot.check(sheet(model), named: "pairing-problems", variant: variant)
    }

    @Test("no camera, and no name")
    internal func withoutCamera() async throws {
        defer { test.remove() }
        test.camera.canScan = false
        let model = try await ready()
        model.rename("")
        ScreenSnapshot.check(sheet(model), named: "pairing-no-camera", variant: .light)
    }

    @Test("the camera's picture, after a code that isn't ngterm's", arguments: ScreenVariant.allCases)
    internal func scan(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let page = scanPage(try await ready(), refusal: .notACode)
        ScreenSnapshot.check(NavigationStack { page }, named: "pairing-scan", variant: variant)
    }

    @Test("the camera's picture, after a code of agterm, with the machine form offered")
    internal func scanOfAgterm() async throws {
        defer { test.remove() }
        let page = scanPage(try await ready(), refusal: PairingRefusal(note: TestPairing.agtermNote, number: 1))
        ScreenSnapshot.check(NavigationStack { page }, named: "pairing-scan-agterm", variant: .light)
    }

    @Test("waiting for the machine")
    internal func waiting() async throws {
        defer { test.remove() }
        let (model, gate) = try await paired(to: .waitingForNetwork)
        ScreenSnapshot.check(sheet(model), named: "pairing-waiting", variant: .light)
        gate.open()
    }

    @Test("the digits to compare", arguments: ScreenVariant.allCases)
    internal func digits(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let (model, gate) = try await paired(to: .confirming(digits: "402718"))
        ScreenSnapshot.check(sheet(model), named: "pairing-digits", variant: variant)
        gate.open()
    }

    @Test("a recorded or shared screen shows no digits")
    internal func captured() async throws {
        defer { test.remove() }
        let (model, gate) = try await paired(to: .confirming(digits: "402718"))
        ScreenSnapshot.check(sheet(model, captured: true), named: "pairing-captured", variant: .light)
        gate.open()
    }

    @Test("the host key that the code names", arguments: ScreenVariant.allCases)
    internal func hostKey(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let (model, gate) = try await paired(to: .connecting)
        test.core.emit(.hostKeyUnknown(machineId: "paired-1", fingerprint: TestPairing.hostKey))
        await test.settled()
        ScreenSnapshot.check(sheet(model), named: "pairing-host-key", variant: variant)
        gate.open()
    }

    @Test("a machine paired", arguments: ScreenVariant.allCases)
    internal func done(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let machine = TestPairing.machine(id: "paired-1", keyId: "k1")
        ScreenSnapshot.check(
            sheet(try await ended(.paired(machine: machine))),
            named: "pairing-paired",
            variant: variant
        )
    }

    @Test("a host key that the code doesn't name", arguments: ScreenVariant.allCases)
    internal func foreignKey(variant: ScreenVariant) async throws {
        defer { test.remove() }
        let offered = "SHA256:Zx9vT2mQ8rLk4wJ1nB6cY3pH7sD0fG5aE2uI9oK8tR4"
        ScreenSnapshot.check(
            sheet(try await ended(.hostKeyNotInCode(offered: offered))),
            named: "pairing-foreign-key",
            variant: variant
        )
    }

    @Test("a machine out of reach, with another try and another code")
    internal func unreachable() async throws {
        defer { test.remove() }
        ScreenSnapshot.check(
            sheet(try await ended(.unreachable(reason: "no network leads to the machine"))),
            named: "pairing-unreachable",
            variant: .light
        )
    }
}
