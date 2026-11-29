import SwiftUI
import Testing
import UIKit

@testable import NgtermFeatures

/// A prompt field with ``FieldArrival`` behind it takes the first responder as it joins a window when the keyboard was
/// handed over to it, as a tap would, and stays as it is when not.
@MainActor
@Suite("a prompt field taking the keyboard as it joins a window")
internal struct FieldArrivalTests {
    // how many layout passes, a beat apart, a field that takes nothing gets
    private static let passes = 10
    private static let beat = 20

    private static func field(asked: @escaping @MainActor () -> Bool) -> some View {
        TextField("Prompt", text: .constant(""), axis: .vertical)
            .background {
                FieldArrival(takes: asked)
            }
    }

    private static func textViews(in view: UIView) -> [UITextView] {
        ((view as? UITextView).map { [$0] } ?? []) + view.subviews.flatMap(textViews)
    }

    private static func window(showing view: some View) throws -> UIWindow {
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: ScreenVariant.size))
        let window = try #require(made as? UIWindow)
        window.rootViewController = UIHostingController(rootView: view)
        window.makeKeyAndVisible()
        return window
    }

    @Test("a field the keyboard was handed over to takes it as it joins a window")
    internal func takes() async throws {
        let asked = FetchCount()
        let field = Self.field {
            asked.count += 1
            return true
        }
        let window = try Self.window(showing: field)
        defer { window.isHidden = true }
        await Wait.until { Self.textViews(in: window).contains(where: \.isFirstResponder) }
        #expect(asked.count == 1)
    }

    @Test("a field with nothing handed over leaves the keyboard down")
    internal func leaves() async throws {
        let asked = FetchCount()
        let field = Self.field {
            asked.count += 1
            return false
        }
        let window = try Self.window(showing: field)
        defer { window.isHidden = true }
        await Wait.until { asked.count == 1 }
        for _ in 0..<Self.passes {
            window.layoutIfNeeded()
            try await Task.sleep(for: .milliseconds(Self.beat))
        }
        let focused = Self.textViews(in: window).contains(where: \.isFirstResponder)
        #expect(!focused)
        #expect(asked.count == 1)
    }
}
