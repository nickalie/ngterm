import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import NgtermPlatform
import NgtermTerminal
import SwiftUI
import Testing
import UIKit

@testable import NgtermFeatures

/// Which terminals of a split VoiceOver reaches, in the session view of a regular width: those that nothing covers.
///
/// UIKit gives VoiceOver the views that are accessibility elements. The tree that a UI test reads can't tell: it also
/// lists what is hidden from VoiceOver.
@MainActor
@Suite("the terminals VoiceOver reaches")
internal struct SessionVoiceOverTests {
    private static let split = SessionWorld.panes

    // `world`'s session view in a window, its panes side by side
    private static func show(_ world: SessionWorld) throws -> UIWindow {
        let shot = ScaffoldShot(device: .tablet, isDark: false, isAccessibility: false)
        let screen = NavigationStack {
            SessionScreen(
                graph: world.graph,
                session: SessionWorld.key,
                actions: SessionActions(
                    close: ScreenSnapshot.ignore,
                    open: { _ in ScreenSnapshot.ignore() },
                    openInNewWindow: nil
                ),
                keyboard: TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
            )
        }
        .ngtermTheme()
        .environment(\.horizontalSizeClass, .regular)
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: shot.size))
        let window = try #require(made as? UIWindow)
        window.traitOverrides.horizontalSizeClass = .regular
        window.rootViewController = UIHostingController(rootView: screen)
        window.isHidden = false
        return window
    }

    private static func terminals(in view: UIView) -> [TerminalView] {
        ((view as? TerminalView).map { [$0] } ?? []) + view.subviews.flatMap(terminals)
    }

    // the panes whose terminals are on screen, all of them or only those VoiceOver reaches
    private static func panes(of world: SessionWorld, in window: UIWindow, reached: Bool) -> [String] {
        window.layoutIfNeeded()
        let shown = terminals(in: window).filter { !reached || $0.isAccessibilityElement }
        return split.filter { paneId in
            let client = world.graph.panes.shown[SessionWorld.pane(paneId)]?.client as AnyObject?
            return shown.contains { $0.pane as AnyObject === client }
        }
    }

    // waits until VoiceOver reaches the terminals of `reached` alone, both panes' terminals on screen
    private static func expect(
        _ reached: [String],
        of world: SessionWorld,
        in window: UIWindow,
        _ when: Comment
    ) async {
        await Wait.until {
            panes(of: world, in: window, reached: true) == reached
                && panes(of: world, in: window, reached: false) == split
        }
        #expect(panes(of: world, in: window, reached: true) == reached, when)
    }

    // a split with both panes shown, in a window
    private static func open(_ world: SessionWorld) async throws -> UIWindow {
        try await world.attach()
        await world.stream(SessionWorld.split("vertical"))
        await world.show("P1", "P2")
        let window = try show(world)
        await expect(split, of: world, in: window, "nothing covers the panes")
        return window
    }

    @Test("under a page over the session neither, and both again once it is hidden")
    internal func sessionPage() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let window = try await Self.open(world)
        defer { window.isHidden = true }
        var page = fakePage(load: .loaded)
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
        await Self.expect([], of: world, in: window, "a page covers the session")
        page.hidden = true
        await world.emit(.pageChanged(page: page))
        await Self.expect(Self.split, of: world, in: window, "the page is hidden")
    }

    @Test("under a page over one pane the other alone, and both again once it is hidden")
    internal func panePage() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let window = try await Self.open(world)
        defer { window.isHidden = true }
        var page = fakePage(paneId: "P1", load: .loaded)
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
        await Self.expect(["P2"], of: world, in: window, "a page covers the first pane")
        page.hidden = true
        await world.emit(.pageChanged(page: page))
        await Self.expect(Self.split, of: world, in: window, "the page is hidden")
    }

    @Test("under a veil over one pane the other alone, and both again once it goes")
    internal func veil() async throws {
        let world = SessionWorld()
        defer { world.remove() }
        let window = try await Self.open(world)
        defer { window.isHidden = true }
        let pane = SessionWorld.pane("P1")
        await world.emit(.paneLead(pane: pane, role: .follower, covered: true))
        await Self.expect(["P2"], of: world, in: window, "another device drives the first pane")
        await world.emit(.paneLead(pane: pane, role: .leader, covered: false))
        await Self.expect(Self.split, of: world, in: window, "this device drives it")
    }

    @Test("under a chat the other pane's alone, and both once the pane shows its terminal")
    internal func chat() async throws {
        let chat = ChatWorld()
        defer { chat.remove() }
        try await chat.open()
        await chat.world.show("P2")
        let window = try Self.show(chat.world)
        defer { window.isHidden = true }
        await Self.expect(["P2"], of: chat.world, in: window, "the first pane shows its chat")
        let keyboard = TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
        SessionModel(graph: chat.graph, key: SessionWorld.key, keyboard: keyboard).pick("P1", .terminal)
        await Self.expect(Self.split, of: chat.world, in: window, "the first pane shows its terminal")
    }
}
