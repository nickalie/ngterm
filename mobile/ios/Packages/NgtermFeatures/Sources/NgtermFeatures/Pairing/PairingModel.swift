import Foundation
import NgtermCore
import NgtermPlatform
import Observation

/// Pairing with a machine by the code its screen shows (mobile/android's `PairingViewModel`).
///
/// The code is a credential: it stays in this class, in memory, and goes nowhere but to the core. The core pins the
/// host key; the machine is saved once the core says that it accepts this device's key, even if the page has closed by
/// then.
@MainActor
@Observable
internal final class PairingModel {
    // a retry keeps the id, so the core knows the host key it saw; another code is another machine
    private struct Attempt: Hashable {
        let code: String
        let offer: PairingOffer
        let keyId: String
        let name: String
        let machineId: String
    }

    private enum Standing: Hashable {
        case code(refusal: PairingRefusal?)
        case ended(Attempt, PairingOutcome)
        case running(Attempt)
    }

    /// The name this device pairs under, as the machines will list it.
    internal private(set) var name: String
    /// How the page uses the camera.
    internal private(set) var camera: CameraUse
    private var standing = Standing.code(refusal: nil)
    private var picked: String?
    // the last code of agterm, and how many there were: the camera can read one code again and again
    @ObservationIgnored private var agtermCode: String?
    @ObservationIgnored private var agtermCodes = 0
    @ObservationIgnored private let graph: AppGraph

    /// Where the page stands.
    internal var stage: PairingStage {
        switch standing {
        case .code(let refusal):
            .code(refusal: refusal)

        case .ended(let attempt, let outcome):
            .ended(offer: attempt.offer, outcome: outcome)

        case .running(let attempt):
            .running(
                offer: attempt.offer,
                step: graph.connections.pairings[attempt.machineId] ?? .connecting,
                question: question(of: attempt)
            )
        }
    }

    /// The app's keys, for a choice when there is more than one.
    internal var keys: [AppKey] {
        graph.keys.keys
    }

    /// The key this device signs in with: the one picked, or the first.
    internal var keyId: String {
        let ids = keys.map(\.id)
        return ids.first { $0 == picked } ?? ids.first ?? ""
    }

    /// Whether a code can be taken: the machine lists a name and accepts a key.
    internal var isReady: Bool {
        !name.isEmpty && !keyId.isEmpty
    }

    /// Whether a code was taken and its pairing has not ended.
    internal var isPairing: Bool {
        guard case .running = standing else {
            return false
        }
        return true
    }

    /// What keeps the screen on.
    internal var screen: ScreenAwake {
        graph.screenAwake
    }

    /// The pairing over `graph`, under the name the last one used, or the device's own.
    internal init(graph: AppGraph) {
        self.graph = graph
        let kept = graph.settings.settings.phoneName
        name = kept.isEmpty ? graph.pairing.deviceName : kept
        camera = graph.pairing.camera.canScan ? .off : .absent
    }

    /// The user names this device `text`, of which the machines keep what they can list.
    internal func rename(_ text: String) {
        name = PhoneName.clean(text)
    }

    /// The user picks the key `id`.
    internal func pickKey(_ id: String) {
        picked = id
    }

    /// Starts scanning, once the user lets the app use the camera.
    internal func scan() async {
        guard camera != .absent, isReady else {
            return
        }
        let isAllowed = await graph.pairing.camera.allow()
        // a code pasted while iOS asked has started its pairing
        guard case .code = standing else {
            return
        }
        standing = .code(refusal: nil)
        camera = isAllowed ? .scanning : .refused
    }

    /// Back to the ways to give a code.
    internal func stopScanning() {
        if camera == .scanning {
            camera = .off
        }
    }

    /// The camera couldn't be opened, or stopped.
    internal func cameraFailed() {
        if camera == .scanning {
            camera = .failed
        }
    }

    /// Takes the clipboard's text as a code.
    internal func paste() {
        take(graph.clipboard.text() ?? "")
    }

    /// Takes `text`, scanned or pasted: a pairing code starts the pairing, any other text says what it is.
    internal func take(_ text: String) {
        guard case .code = standing, isReady else {
            return
        }
        let code = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let offer = graph.pairing.readCode(code) else {
            standing = .code(refusal: refusal(of: code))
            return
        }
        stopScanning()
        let named = name
        // a name the store can't keep is asked for again next time
        try? graph.settings.update { $0.phoneName = named }
        pair(
            Attempt(
                code: code,
                offer: offer,
                keyId: keyId,
                name: named,
                machineId: graph.pairing.makeMachineId()
            )
        )
    }

    /// Pairs once more by the same code, after a failure that another try may get past.
    internal func retry() {
        if case .ended(let attempt, _) = standing {
            pair(attempt)
        }
    }

    /// The user's answer about the machine's unknown host key `fingerprint`.
    internal func answerHostKey(_ fingerprint: String, trust: Bool) {
        if case .running(let attempt) = standing {
            graph.connections.answerHostKey(machineId: attempt.machineId, fingerprint: fingerprint, trust: trust)
        }
    }

    /// Drops the pairing under way or the one that ended, for another code.
    internal func restart() {
        cancel()
        standing = .code(refusal: nil)
    }

    /// The page has gone: the scan stops and a pairing under way is cancelled.
    internal func close() {
        stopScanning()
        cancel()
    }

    private func refusal(of text: String) -> PairingRefusal {
        guard let note = agtermCodeNote(text) else {
            return .notACode
        }
        if text != agtermCode {
            agtermCode = text
            agtermCodes += 1
        }
        return PairingRefusal(note: note, number: agtermCodes)
    }

    private func cancel() {
        if case .running(let attempt) = standing {
            graph.connections.cancelPairing(machineId: attempt.machineId)
        }
    }

    private func question(of attempt: Attempt) -> ConnectPrompt? {
        let machine = attempt.offer.machine
        switch graph.connections.link(of: attempt.machineId) {
        case .hostKeyUnknown(let fingerprint):
            return .hostKey(machine: machine, fingerprint: fingerprint)

        case .signIn(let message, let url, _):
            return .signIn(machine: machine, message: message, url: url)

        default:
            return nil
        }
    }

    private func pair(_ attempt: Attempt) {
        let running = Standing.running(attempt)
        standing = running
        // it outlives the page: the machine may accept this device's key as the page closes
        Task {
            let end = await outcome(of: attempt)
            if standing == running {
                standing = end
            }
        }
    }

    private func outcome(of attempt: Attempt) async -> Standing {
        let request = PairingRequest(
            machineId: attempt.machineId,
            code: attempt.code,
            keyId: attempt.keyId,
            deviceName: attempt.name,
            machines: graph.machines.machines.map(\.core)
        )
        do {
            let outcome = try await graph.connections.pair(request)
            if case .paired(let machine) = outcome {
                try graph.machines.save(StoredMachine(machine))
                graph.connections.connect(machine)
            }
            return .ended(attempt, outcome)
        } catch MobileError.Cancelled {
            return .code(refusal: nil)
        } catch let error as MobileError {
            return .ended(attempt, .failed(reason: error.reason))
        } catch {
            return .ended(attempt, .failed(reason: ErrorWords.of(error)))
        }
    }

    deinit {
        // nothing to release: the pairing's task holds the model until it ends
    }
}
