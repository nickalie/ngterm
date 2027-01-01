import NgtermCoreFakes
import NgtermFeatures
import SwiftUI
import Testing
import UIKit

@testable import NgTerm

/// A window of the app's scene showing a view of the app's (a sheet, a cover, a list's cells and the first responder
/// need one), the fake world's graph behind it, and the waits on what the view does.
@MainActor
internal enum AppWindow {
    // how often a wait looks at its condition, and how many times: counted in looks, not in time, so a busy
    // simulator's stall leaves the view its turns to get there
    private static let stepMilliseconds = 20
    private static let looks = 500

    /// The session `work` of `split`.
    internal static var work: SessionKey {
        SessionKey(machineId: FakeSessionWorld.machineId, sessionId: FakeSessionWorld.sessionId)
    }

    /// The fake world's graph past its first run, with `split` and its session `work` (``FakeSessionWorld``), and its
    /// core.
    internal static func sessionWorld() throws -> (AppGraph, FakeMobileCore) {
        let graph = CoreChoice(arguments: [
            CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeSessionArgument,
        ]).graph
        return (graph, try #require(graph.connections.core as? FakeMobileCore))
    }

    /// `graph` started, `split` connected and `work` attached.
    internal static func attachWork(_ graph: AppGraph) async throws {
        graph.start()
        try await until { graph.connections.links[work.machineId] == .connected }
        try await graph.connections.attach(machineId: work.machineId, sessionId: work.sessionId)
    }

    /// `view` in a window of the app's scene, shown; the caller hides the window when done.
    internal static func show(_ view: some View) throws -> (UIWindow, UIViewController) {
        let scene = try #require(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.makeKeyAndVisible()
        return (window, host)
    }

    /// Waits for `condition`, about 10 s on an idle simulator, failing the test when it doesn't come.
    internal static func until(_ condition: () -> Bool) async throws {
        try await until("timed out waiting", condition)
    }

    /// Waits for `condition` as ``until(_:)`` does, failing the test with `what` when it doesn't come.
    internal static func until(_ what: Comment, _ condition: () -> Bool) async throws {
        var looked = 0
        while !condition(), looked < looks {
            looked += 1
            try await Task.sleep(for: .milliseconds(stepMilliseconds))
        }
        try #require(condition(), what)
    }

    /// What `call` returns, waited for as ``until(_:)`` waits.
    ///
    /// A call that never returns fails the test with `what`, so a resume that never comes costs seconds, not the
    /// whole run. The task that runs `call` is then cancelled, but the cancel stops only work that looks for it: a
    /// wait on a continuation with no cancellation handler (the fakes' cues) or on another task's `value` stays
    /// suspended until the test process ends. A suspended task does not keep the process alive, so this leaks the
    /// held work and does not hold the run.
    internal static func value<Value>(
        _ what: Comment,
        of call: @escaping @MainActor () async throws -> Value
    ) async throws -> Value {
        let outcome = Outcome<Value>()
        let running = Task {
            do {
                outcome.result = .success(try await call())
            } catch {
                outcome.result = .failure(error)
            }
        }
        do {
            try await until(what) { outcome.result != nil }
        } catch {
            running.cancel()
            throw error
        }
        return try #require(outcome.result).get()
    }

    /// The views of type `kind` under `view`, its own included.
    internal static func views<Kind: UIView>(_ kind: Kind.Type, in view: UIView) -> [Kind] {
        let own: [Kind] = (view as? Kind).map { [$0] } ?? []
        return own + view.subviews.flatMap { views(kind, in: $0) }
    }

    /// The titles the navigation bars under `view` show.
    internal static func titles(in view: UIView) -> [String] {
        views(UINavigationBar.self, in: view).flatMap { bar in
            (bar.items ?? []).compactMap(\.title)
        }
    }

    /// The navigation stack that `host` holds.
    internal static func stack(in host: UIViewController) -> UINavigationController? {
        stacks(in: host).first
    }

    /// Every navigation stack from `host` down, the outer ones first.
    internal static func stacks(in host: UIViewController) -> [UINavigationController] {
        let own = (host as? UINavigationController).map { [$0] } ?? []
        return own + host.children.flatMap { stacks(in: $0) }
    }

    /// Whether `host` shows a sheet that has come up and isn't going (one question's sheet gives way to the next's).
    internal static func showsSheet(_ host: UIViewController) -> Bool {
        guard let sheet = host.presentedViewController else {
            return false
        }
        return !sheet.isBeingPresented && !sheet.isBeingDismissed
    }

    /// The sheet over `host`, once it has come up.
    internal static func sheet(over host: UIViewController) async throws -> UIViewController {
        try await until("no sheet came up") { showsSheet(host) }
        return try #require(host.presentedViewController)
    }

    /// The system's alert over `host`, or over the sheet that `host` shows, once it is there.
    internal static func alert(over host: UIViewController) async throws -> UIAlertController {
        var found: UIAlertController?
        try await until("no alert came up") {
            var top = host.presentedViewController
            while let next = top?.presentedViewController {
                top = next
            }
            found = top as? UIAlertController
            return found != nil
        }
        return try #require(found)
    }

    /// Whether a swipe down closes the sheet that `host` shows.
    internal static func takesSwipe(_ host: UIViewController) throws -> Bool {
        let sheet = try #require(host.presentedViewController)
        let presentation = try #require(sheet.presentationController)
        let allows = presentation.delegate?.presentationControllerShouldDismiss?(presentation) ?? true
        return allows && !sheet.isModalInPresentation
    }

    /// Swipes the sheet that `host` shows away, as the user's swipe down ends it.
    internal static func swipeAway(_ host: UIViewController) throws {
        let isAllowed = try takesSwipe(host)
        #expect(isAllowed, "the sheet can be swiped away")
        let sheet = try #require(host.presentedViewController)
        let presentation = try #require(sheet.presentationController)
        let delegate = presentation.delegate
        delegate?.presentationControllerWillDismiss?(presentation)
        sheet.dismiss(animated: false)
        delegate?.presentationControllerDidDismiss?(presentation)
    }

    /// The first line field under `view`, once there is one.
    internal static func field(in view: UIView) async throws -> UITextField {
        var found: UITextField?
        try await until("no field came up") {
            found = views(UITextField.self, in: view).first
            return found != nil
        }
        return try #require(found)
    }

    /// Types `text` at the end of `field`, as the keyboard does.
    internal static func enter(_ text: String, in field: any UIView & UITextInput) {
        _ = field.becomeFirstResponder()
        let end = field.endOfDocument
        field.selectedTextRange = field.textRange(from: end, to: end)
        field.insertText(text)
        // text inserted in code may not reach the field's targets
        (field as? UITextField)?.sendActions(for: .editingChanged)
    }
}
