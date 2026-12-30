import NgtermCore
import NgtermCoreFakes
import NgtermPlatform
import SwiftUI
import Testing
import UIKit
import VisionKit

@testable import NgTerm
@testable import NgtermFeatures

/// Add machine in a window of the app's scene: the name it pairs under, a camera that can't be opened (a simulator has
/// none), and a pairing under way, which only Close ends.
@MainActor
@Suite("the Add machine sheet")
internal struct PairingSheetTests {
    // a camera that the user lets the app use
    private struct AllowedCamera: CameraAccess {
        var canScan: Bool {
            true
        }

        func allow() -> Bool {
            true
        }
    }

    private let directory = FileManager.default.temporaryDirectory.appending(path: "PairingSheetTests-\(UUID())")

    private static func page(_ model: PairingModel) -> some View {
        PairingView(model: model) {
            // no test here goes on by hand
        } onOpen: { _ in
            // no machine is paired here
        } onClose: {
            // the test closes the window
        }
        .environment(\.scenePhase, .active)
    }

    // no text is a pairing code here
    private static func read(_: String) -> PairingOffer? {
        nil
    }

    // the text field of `view`, once it is there: one that wraps is a text view
    private static func nameField(in view: UIView) async throws -> any UIView & UITextInput {
        var found: (any UIView & UITextInput)?
        try await AppWindow.until("the name's field") {
            found = AppWindow.views(UITextField.self, in: view).first
            if found == nil {
                found = AppWindow.views(UITextView.self, in: view).first
            }
            return found != nil
        }
        return try #require(found)
    }

    private static func text(of field: any UIView & UITextInput) -> String? {
        field.textRange(from: field.beginningOfDocument, to: field.endOfDocument).flatMap { field.text(in: $0) }
    }

    // an app with a key and a camera, its stores in this test's own directory
    private func graph() async throws -> AppGraph {
        let pins = MemoryHostKeyPins()
        let graph = AppGraph(
            machines: MachineStore(directory: directory),
            settings: SettingsStore(directory: directory),
            keys: AppKeys(
                store: KeyStore(directory: directory),
                vault: MemoryPrivateKeys(),
                maker: CoreKeyMaker(),
                comment: "ngterm@test"
            ),
            pins: pins,
            stores: GraphStores(directory: directory),
            core: FakeMobileCore(hosts: pins),
            notices: FakeNotices(),
            pairing: PairingServices(camera: AllowedCamera(), readCode: Self.read, deviceName: "iPhone") {
                "paired"
            }
        )
        _ = try await graph.keys.generate()
        return graph
    }

    @Test("it opens on the code's page, whose name field shows what the machine's list will")
    internal func name() async throws {
        let graph = FakeWorld.graph(
            arguments: [CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakePairingArgument]
        )
        let view = AddMachineView(machines: MachinesModel(graph: graph)) { _ in
            // no machine is paired here
        }
        let (window, host) = try AppWindow.show(view)
        defer { window.isHidden = true }
        try await AppWindow.until("the title") { AppWindow.titles(in: host.view).contains("Add machine") }
        let field = try await Self.nameField(in: host.view)
        #expect(Self.text(of: field) == "iPhone")

        AppWindow.enter(" \"2\"", in: field)
        try await AppWindow.until("the name with no space and no quote") { Self.text(of: field) == "iPhone2" }
    }

    @Test("a camera that can't be opened ends the scan, and leaves the other ways to give the code")
    internal func cameraFails() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = PairingModel(graph: try await graph())
        let (window, host) = try AppWindow.show(Self.page(model))
        defer { window.isHidden = true }
        _ = try await Self.nameField(in: host.view)

        await model.scan()
        #expect(model.camera == .scanning)
        try await AppWindow.until("the scan ends") { model.camera == .failed }
        #expect(model.stage == .code(isRefused: false))
        _ = try await Self.nameField(in: host.view)
        #expect(model.isReady, "a code can still be pasted")
    }

    @Test("a camera taken away while it scans is told once")
    internal func cameraLost() {
        var lost = 0
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])])
        let coordinator = CodeScanner.Coordinator { _ in
            Issue.record("no code was in the picture")
        } onFailure: {
            lost += 1
        }
        coordinator.dataScanner(scanner, becameUnavailableWithError: .cameraRestricted)
        #expect(lost == 1)
    }

    @Test("no swipe closes a pairing that waits for a sign-in, and closing the sheet cancels it")
    internal func signIn() async throws {
        let graph = CoreChoice(arguments: [
            CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakePairingArgument,
            CoreChoice.fakePairingSignInArgument,
        ]).graph
        let core = try #require(graph.connections.core as? FakeMobileCore)
        let model = PairingModel(graph: graph)
        let shown = Color.clear.sheet(isPresented: .constant(true)) { Self.page(model) }
        let (window, host) = try AppWindow.show(shown)
        defer { window.isHidden = true }
        _ = try await AppWindow.sheet(over: host)
        #expect(try AppWindow.takesSwipe(host), "nothing is under way yet")

        model.paste()
        try await AppWindow.until("the host key's question") {
            if case .running(_, _, .some(.hostKey(_, FakePairingWorld.hostKey))) = model.stage {
                return true
            }
            return false
        }
        try await AppWindow.until("the sheet holds") { (try? AppWindow.takesSwipe(host)) == false }
        model.answerHostKey(FakePairingWorld.hostKey, trust: true)
        try await AppWindow.until("the sign-in") {
            if case .running(_, _, .some(.signIn)) = model.stage {
                return true
            }
            return false
        }
        try await AppWindow.until("the sheet still holds") { (try? AppWindow.takesSwipe(host)) == false }

        host.dismiss(animated: false)
        let cancelled = FakeCall("cancelPairing", [FakePairingWorld.machineId])
        try await AppWindow.until("the pairing is cancelled") { core.calls.contains(cancelled) }
        #expect(graph.machines.machines.isEmpty)
    }
}
