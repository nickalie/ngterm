import NgtermDesign
import SwiftUI
import Testing
import UIKit

/// What moves on its own in a window of the app's scene (mobile/ios/DESIGN.md > Motion): a status that blinks and the
/// line of work with no known end, each still where nothing may move.
@MainActor
@Suite("what moves on its own")
internal struct MotionTests {
    private static let frame = CGRect(x: 40, y: 240, width: 240, height: 80)
    // more pictures than a still view gives as its window comes up
    private static let moving = 8
    private static let looks = 40

    private static let views: [(name: String, view: AnyView)] = [
        ("a blinking status", AnyView(AgentStatusBadge(status: "blocked", blinks: true))),
        ("work with no known end", AnyView(ProgressLine(WorkProgress(.working)))),
    ]

    private static func show(_ view: AnyView, isStill: Bool) throws -> UIWindow {
        let shown = view.padding().ngtermTheme().environment(\.standsStill, isStill)
        let (window, _) = try AppWindow.show(shown)
        window.frame = frame
        return window
    }

    // what `window` shows now
    private static func picture(of window: UIWindow) -> Data {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let renderer = UIGraphicsImageRenderer(bounds: window.bounds, format: format)
        return renderer.pngData { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: false)
        }
    }

    @Test("a blinking status and the line of work with no known end keep moving")
    internal func moves() async throws {
        for (name, view) in Self.views {
            let window = try Self.show(view, isStill: false)
            defer { window.isHidden = true }
            var seen: Set<Data> = []
            try await AppWindow.until("\(name) stands still") {
                seen.insert(Self.picture(of: window))
                return seen.count >= Self.moving
            }
        }
    }

    @Test("they stand still where nothing may move")
    internal func standsStill() async throws {
        for (name, view) in Self.views {
            let window = try Self.show(view, isStill: true)
            defer { window.isHidden = true }
            var seen: Set<Data> = []
            for _ in 0..<Self.looks {
                seen.insert(Self.picture(of: window))
                try await Task.sleep(for: .milliseconds(20))
            }
            #expect(seen.count < Self.moving, "\(name) moves")
        }
    }
}
