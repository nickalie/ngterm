import Foundation
import NgtermCore
import NgtermCoreFakes
import NgtermPlatform
import SwiftUI
import Testing
import UIKit

@testable import NgtermFeatures

/// Pairing by a code over the fake core, as mobile/android's `PairingRouteTest`: which text starts one, its steps and
/// its host key's question, how it ends, and what a close leaves behind.
@MainActor
@Suite("pairing with a machine")
internal struct PairingModelTests {
    private let test = TestGraph()

    // a page ready to take a code, with the app's one key
    private func ready() async throws -> (PairingModel, AppKey) {
        let key = try await test.seedKey()
        return (PairingModel(graph: test.graph), key)
    }

    private func running(_ step: PairingStep, question: ConnectPrompt? = nil) -> PairingStage {
        .running(offer: TestPairing.offer, step: step, question: question)
    }

    private func ended(_ outcome: PairingOutcome) -> PairingStage {
        .ended(offer: TestPairing.offer, outcome: outcome)
    }

    // the sheet of `model` in a window, which the test hides
    private func mount(_ model: PairingModel) throws -> UIWindow {
        let view = PairingView(model: model, onManual: ScreenSnapshot.ignore) { _ in
            // no session opens
        } onClose: {
            // the window stays
        }
        .environment(\.scenePhase, .active)
        // UIView's initializer runs UIWindow's, which has no scene here
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: ScreenVariant.size))
        let window = try #require(made as? UIWindow)
        window.rootViewController = UIHostingController(rootView: view)
        window.makeKeyAndVisible()
        return window
    }

    @Test("a pasted code pairs, and the machine is saved and connects")
    internal func pasted() async throws {
        defer { test.remove() }
        let (model, key) = try await ready()
        let machine = TestPairing.machine(id: "paired-1", keyId: key.id)
        test.core.pairingSteps["paired-1"] = [.waitingForHost, .confirming(digits: "402718")]
        test.core.pairingOutcomes["paired-1"] = .paired(machine: machine)
        let gate = test.core.hold("pair")
        test.clipboard.held = " \(TestPairing.code)\n"
        model.rename("my phone")
        model.paste()
        #expect(model.isPairing)
        await Wait.until { model.stage == running(.confirming(digits: "402718")) }
        #expect(test.graph.machines.machines.isEmpty, "nothing is saved before the machine accepts the key")
        gate.open()
        await Wait.until { model.stage == ended(.paired(machine: machine)) }
        #expect(!model.isPairing)
        #expect(test.graph.machines.machines == [StoredMachine(machine)])
        await Wait.until { test.connections.links["paired-1"] == .connected }
        #expect(test.connections.pairings.isEmpty)
        let request = PairingRequest(
            machineId: "paired-1",
            code: TestPairing.code,
            keyId: key.id,
            deviceName: "myphone",
            machines: []
        )
        #expect(test.core.calls.contains(FakeCall("pair", [request])))
        #expect(PairingModel(graph: test.graph).name == "myphone", "the next pairing starts with the name")
    }

    @Test("a text that is no code says so, starts nothing, and the scan goes on")
    internal func notACode() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        await model.scan()
        #expect(model.camera == .scanning)
        model.take("https://example.com")
        #expect(model.stage == .code(isRefused: true))
        #expect(model.camera == .scanning)
        test.clipboard.held = nil
        model.paste()
        #expect(model.stage == .code(isRefused: true))
        #expect(!test.core.calls.contains { $0.method == "pair" })
    }

    @Test("a scanned code stops the scan and pairs once, however many times the camera reads it")
    internal func scanned() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        let gate = test.core.hold("pair")
        await model.scan()
        model.take(TestPairing.code)
        model.take(TestPairing.code)
        #expect(model.camera == .off)
        await gate.reached()
        gate.open()
        await Wait.until { model.stage == ended(.notACode) }
        #expect(test.core.calls.count { $0.method == "pair" } == 1)
    }

    @Test("the camera is asked for at the scan only, and a refusal or a failure leaves the other ways")
    internal func camera() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        #expect(test.camera.asked == 0)
        test.camera.isAllowed = false
        await model.scan()
        #expect(model.camera == .refused)
        #expect(test.camera.asked == 1)
        test.camera.isAllowed = true
        await model.scan()
        #expect(model.camera == .scanning)
        model.cameraFailed()
        #expect(model.camera == .failed)
        await model.scan()
        model.stopScanning()
        #expect(model.camera == .off)
        #expect(model.stage == .code(isRefused: false))
        test.camera.canScan = false
        let without = PairingModel(graph: test.graph)
        #expect(without.camera == .absent)
        await without.scan()
        #expect(without.camera == .absent)
    }

    @Test("no code is taken without a name or without a key")
    internal func notReady() async throws {
        defer { test.remove() }
        let keyless = PairingModel(graph: test.graph)
        #expect(keyless.name == "iPhone")
        #expect(!keyless.isReady)
        let (model, key) = try await ready()
        #expect(model.isReady)
        #expect(model.keyId == key.id)
        model.rename(" \" ")
        #expect(!model.isReady)
        model.take(TestPairing.code)
        await model.scan()
        #expect(model.stage == .code(isRefused: false))
        #expect(model.camera == .off)
    }

    @Test("the key picked is the one the machine gets")
    internal func pickedKey() async throws {
        defer { test.remove() }
        let (model, first) = try await ready()
        let second = try await test.graph.keys.rotate()
        #expect(Set(model.keys.map(\.id)) == [first.id, second.id])
        let picked = try #require(model.keys.last?.id)
        #expect(model.keyId != picked, "another key is the one with no pick")
        model.pickKey(picked)
        #expect(model.keyId == picked)
        model.take(TestPairing.code)
        await Wait.until { !model.isPairing }
        let sent = test.core.calls.filter { $0.method == "pair" }.compactMap { call in
            (call.args.first as? PairingRequest)?.keyId
        }
        #expect(sent == [picked])
    }

    @Test("the host key's question shows while the pairing waits, and the answer goes to the core")
    internal func hostKey() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        test.core.pairingOutcomes["paired-1"] = .hostKeyNotTrusted
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await gate.reached()
        test.core.emit(.hostKeyUnknown(machineId: "paired-1", fingerprint: TestPairing.hostKey))
        let question = ConnectPrompt.hostKey(machine: TestPairing.offer.machine, fingerprint: TestPairing.hostKey)
        await Wait.until { model.stage == running(.connecting, question: question) }
        #expect(test.pins.all.isEmpty, "nothing is pinned before the core says it")
        model.answerHostKey(TestPairing.hostKey, trust: false)
        #expect(model.stage == running(.connecting))
        gate.open()
        await Wait.until { model.stage == ended(.hostKeyNotTrusted) }
        let answer = test.core.calls.first { $0.method == "answerHostKey" }
        #expect(answer == FakeCall("answerHostKey", ["paired-1", TestPairing.hostKey, false]))
        #expect(test.graph.machines.machines.isEmpty)
        #expect(test.connections.links.isEmpty)
    }

    @Test("a sign-in that a login waits for shows until that login is over, and goes with its pairing")
    internal func signIn() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await gate.reached()
        let asked = FakeSignIn.tailscale
        let request = MobileEvent.signInRequested(machineId: "paired-1", message: asked.message, url: asked.url)
        let question = ConnectPrompt.signIn(
            machine: TestPairing.offer.machine,
            message: asked.message,
            url: asked.url
        )
        test.core.emit(request)
        await Wait.until { model.stage == running(.connecting, question: question) }
        test.core.emit(.pairing(machineId: "paired-1", step: .waitingForHost))
        await Wait.until { model.stage == running(.waitingForHost) }
        test.core.emit(request)
        await Wait.until { model.stage == running(.waitingForHost, question: question) }
        model.restart()
        #expect(model.stage == .code(isRefused: false))
        #expect(test.core.calls.contains(FakeCall("cancelPairing", ["paired-1"])))
        gate.open()
        await Wait.until { test.connections.pairings.isEmpty }
        #expect(test.connections.links.isEmpty)
    }

    @Test("the page keeps the screen on while the digits show, and no longer", arguments: [false, true])
    internal func screenOn(closes: Bool) async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        let window = try mount(model)
        defer { window.isHidden = true }
        test.core.pairingSteps["paired-1"] = [.waitingForHost]
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await gate.reached()
        await Wait.until { model.stage == running(.waitingForHost) }
        #expect(!test.graph.screenAwake.isAwake)
        test.core.emit(.pairing(machineId: "paired-1", step: .confirming(digits: "402718")))
        await Wait.until { test.graph.screenAwake.isAwake }
        if closes {
            model.close()
            #expect(!test.graph.screenAwake.isAwake)
            gate.open()
        } else {
            gate.open()
            await Wait.until { model.stage == ended(.notACode) }
            await Wait.until { !test.graph.screenAwake.isAwake }
            #expect(!test.core.calls.contains { $0.method == "cancelPairing" }, "the page still shows")
        }
    }

    @Test("a retry keeps the machine's id, and another code is another machine")
    internal func retryAndRestart() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        test.core.pairingOutcomes["paired-1"] = .unreachable(reason: "no route")
        model.take(TestPairing.code)
        await Wait.until { model.stage == ended(.unreachable(reason: "no route")) }
        test.core.pairingOutcomes["paired-1"] = .keyRefused
        model.retry()
        await Wait.until { model.stage == ended(.keyRefused) }
        model.restart()
        #expect(model.stage == .code(isRefused: false))
        model.retry()
        #expect(model.stage == .code(isRefused: false), "there is no pairing to try again")
        model.take(TestPairing.code)
        await Wait.until { model.stage == ended(.notACode) }
        let ids = test.core.calls.filter { $0.method == "pair" }.compactMap { call in
            (call.args.first as? PairingRequest)?.machineId
        }
        #expect(ids == ["paired-1", "paired-1", "paired-2"])
    }

    @Test("Cancel drops the pairing in the core and takes another code at once")
    internal func cancelled() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await gate.reached()
        model.restart()
        #expect(model.stage == .code(isRefused: false))
        #expect(test.core.calls.contains(FakeCall("cancelPairing", ["paired-1"])))
        gate.open()
        await Wait.until { test.connections.pairings.isEmpty }
        #expect(model.stage == .code(isRefused: false))
    }

    @Test("a pairing the core cancels goes back to the code")
    internal func cancelledByTheCore() async throws {
        defer { test.remove() }
        let (model, _) = try await ready()
        test.core.failNext("pair", with: .Cancelled)
        model.take(TestPairing.code)
        await Wait.until { model.stage == .code(isRefused: false) }
        #expect(!model.isPairing)
    }

    @Test("a close cancels the pairing under way, which leaves no machine")
    internal func closed() async throws {
        defer { test.remove() }
        let (model, key) = try await ready()
        test.core.pairingOutcomes["paired-1"] = .paired(machine: TestPairing.machine(id: "paired-1", keyId: key.id))
        let gate = test.core.hold("pair")
        model.take(TestPairing.code)
        await gate.reached()
        model.close()
        #expect(test.core.calls.contains(FakeCall("cancelPairing", ["paired-1"])))
        gate.open()
        await Wait.until { !model.isPairing }
        #expect(test.graph.machines.machines.isEmpty)
    }

    @Test("a machine that accepts the key is saved, though the page has gone")
    internal func savedWithoutThePage() async throws {
        defer { test.remove() }
        let key = try await test.seedKey()
        let machine = TestPairing.machine(id: "paired-1", keyId: key.id)
        test.core.pairingOutcomes["paired-1"] = .paired(machine: machine)
        let gate = test.core.hold("pair")
        PairingModel(graph: test.graph).take(TestPairing.code)
        await gate.reached()
        gate.open()
        await Wait.until { !test.graph.machines.machines.isEmpty }
        #expect(test.graph.machines.machines == [StoredMachine(machine)])
    }

    @Test("a core that stopped, and a store that takes no machine, end the pairing with their reasons")
    internal func failures() async throws {
        defer { test.remove() }
        let (model, key) = try await ready()
        test.core.failNext("pair", with: .Stopped)
        model.take(TestPairing.code)
        await Wait.until { model.stage == ended(.failed(reason: MobileError.Stopped.reason)) }
        test.core.pairingOutcomes["paired-1"] = .paired(machine: TestPairing.machine(id: "paired-1", keyId: key.id))
        // a file where the stores' directory was takes no store's file
        test.remove()
        try Data().write(to: test.directory)
        model.retry()
        await Wait.until { !model.isPairing }
        guard case .ended(_, .failed(let reason)) = model.stage else {
            Issue.record("not a failure: \(model.stage)")
            return
        }
        #expect(!reason.isEmpty)
        #expect(test.graph.machines.machines.isEmpty)
    }
}
