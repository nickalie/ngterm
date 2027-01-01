import SwiftUI
import Testing
import UIKit

@testable import NgTerm
@testable import NgtermFeatures

/// Settings in a window of the app's scene: a new key opens its public half, and the alerts say why a private key
/// wasn't unlocked.
@MainActor
@Suite("Settings in a window")
internal struct SettingsWindowTests {
    private static let keyId = "fake-key"

    private static func graph(_ arguments: String...) -> AppGraph {
        FakeWorld.graph(arguments: [CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument] + arguments)
    }

    // the alerts of `model` over a window
    private static func show(_ model: ExportKeyModel) throws -> (UIWindow, UIViewController) {
        let notices = ExportNotices(model: model) {
            Issue.record("no key was unlocked")
        }
        return try AppWindow.show(Color.clear.modifier(notices))
    }

    @Test("a key just made opens its public half, once")
    internal func newKey() async throws {
        let model = SettingsModel(graph: Self.graph())
        let (window, _) = try AppWindow.show(SettingsView(model: model, coreVersion: "0.4.0"))
        defer { window.isHidden = true }
        try await AppWindow.until("the form") { AppWindow.titles(in: window).contains("Settings") }
        #expect(!AppWindow.titles(in: window).contains("Public key"))

        await model.rotate()
        #expect(model.keys.count == 2)
        try await AppWindow.until("its public half") { AppWindow.titles(in: window).contains("Public key") }
        try await AppWindow.until("it doesn't open again") { model.newKey == nil }
    }

    @Test("a key made on the page of another opens its public half in place of it")
    internal func newKeyOverAPage() async throws {
        let model = SettingsModel(graph: Self.graph())
        let (window, host) = try AppWindow.show(SettingsView(model: model, coreVersion: "0.4.0"))
        defer { window.isHidden = true }
        await model.rotate()
        try await AppWindow.until("the first key's page") { model.newKey == nil }

        await model.rotate()
        #expect(model.keys.count == 3)
        try await AppWindow.until("the second key's page") { model.newKey == nil }
        #expect(AppWindow.titles(in: window).last == "Public key")
        #expect(AppWindow.stack(in: host)?.viewControllers.count == 2)
    }

    @Test("a key made while a page goes opens its public half after it")
    internal func newKeyAsAPageGoes() async throws {
        let model = SettingsModel(graph: Self.graph())
        let (window, host) = try AppWindow.show(SettingsView(model: model, coreVersion: "0.4.0"))
        defer { window.isHidden = true }
        await model.rotate()
        try await AppWindow.until("the first key's page") { model.newKey == nil }

        let stack = try #require(AppWindow.stack(in: host))
        #expect(stack.popViewController(animated: true) != nil)
        await model.rotate()
        #expect(model.keys.count == 3)
        try await AppWindow.until("the second key's page") { model.newKey == nil }
        #expect(AppWindow.titles(in: window).last == "Public key")
        #expect(stack.viewControllers.count == 2)
    }

    @Test("a device with no passcode is told to set one, and unlocks nothing")
    internal func noPasscode() async throws {
        let graph = Self.graph(CoreChoice.fakeNoPasscodeArgument)
        let model = ExportKeyModel(keys: graph.keys, services: graph.exports)
        let (window, host) = try Self.show(model)
        defer { window.isHidden = true }
        #expect(await !model.start(keyId: Self.keyId))

        let alert = try await AppWindow.alert(over: host)
        #expect(alert.title == "Set a passcode first")
        #expect(alert.message?.contains("it has no passcode") == true)
        #expect(alert.actions.map(\.title) == ["OK"])
        model.dismissNotice()
        try await AppWindow.until("the alert goes") { host.presentedViewController == nil }
        #expect(model.work.keyId == nil)
    }

    @Test("a check of the owner that fails says why, and offers another try")
    internal func notConfirmed() async throws {
        let graph = Self.graph(CoreChoice.fakeAuthFailsOnceArgument)
        let model = ExportKeyModel(keys: graph.keys, services: graph.exports)
        let (window, host) = try Self.show(model)
        defer { window.isHidden = true }
        #expect(await !model.start(keyId: Self.keyId))

        let alert = try await AppWindow.alert(over: host)
        #expect(alert.title == "Couldn't confirm it's you")
        #expect(alert.message?.contains("not recognized") == true)
        #expect(Set(alert.actions.compactMap(\.title)) == ["Try again", "Cancel"])
        model.dismissNotice()
        try await AppWindow.until("the alert goes") { host.presentedViewController == nil }
        #expect(model.work.keyId == nil)
    }
}
