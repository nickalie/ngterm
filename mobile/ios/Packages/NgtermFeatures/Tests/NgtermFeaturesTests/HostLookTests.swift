import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import NgtermPlatform
import NgtermTerminal
import SwiftUI
import Testing
import UIKit

@testable import NgtermFeatures

/// A session in the look of its machine: the look as the core says it, the terminals that take it, and the switch in
/// Settings.
@MainActor
@Suite("a session in the look of its machine")
internal struct HostLookTests {
    private let world = SessionWorld()

    // whether the core was told to take the machines' looks, oldest first
    private static func uses(_ core: FakeMobileCore) -> [Bool] {
        core.calls.filter { $0.method == "useHostLook" }.compactMap { $0.args.first as? Bool }
    }

    private static func terminals(in view: UIView) -> [TerminalView] {
        ((view as? TerminalView).map { [$0] } ?? []) + view.subviews.flatMap(terminals)
    }

    private static func ignore() {
        // a test presses nothing
    }

    // the session view of `world` in a window, in the light appearance, the panes in the app's theme as its root has it
    private func open() throws -> UIWindow {
        let screen = NavigationStack {
            SessionScreen(
                graph: world.graph,
                session: SessionWorld.key,
                actions: SessionActions(close: Self.ignore, open: { _ in Self.ignore() }, openInNewWindow: nil),
                keyboard: TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
            )
        }
        .ngtermTheme()
        .modifier(PanesTheme(graph: world.graph))
        .environment(\.horizontalSizeClass, .compact)
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: ScreenVariant.size))
        let window = try #require(made as? UIWindow)
        window.traitOverrides.userInterfaceStyle = .light
        window.rootViewController = UIHostingController(rootView: screen)
        window.isHidden = false
        window.layoutIfNeeded()
        return window
    }

    private func look(_ look: HostLook?, machine: String = "m1") async {
        await world.emit(.sessionLook(machineId: machine, sessionId: "s1", look: look))
    }

    @Test("a look that comes, changes and goes is the terminal's at once, with no new terminal")
    internal func comesChangesGoes() async throws {
        defer { world.remove() }
        try await world.attach()
        await world.stream(SessionWorld.layout(["P1"], axis: nil, shown: true))
        await world.show("P1")
        let window = try open()
        defer { window.isHidden = true }
        await Wait.until { !Self.terminals(in: window).isEmpty }
        let terminal = try #require(Self.terminals(in: window).first)
        let pane = try #require(terminal.pane as? FakePane)
        #expect(terminal.palette == .drafting)

        await look(FakeHostLook.dark)
        await Wait.until { terminal.palette == .host(FakeHostLook.dark) }
        #expect(pane.colors.last == TerminalPalette.host(FakeHostLook.dark).paneColors)
        #expect(pane.cursors.last == FakePaneCursor(style: "underline", blinks: false))
        await Wait.until { pane.colorSchemes.last == .dark }

        await look(FakeHostLook.light)
        await Wait.until { terminal.palette == .host(FakeHostLook.light) }
        #expect(pane.cursors.last == FakePaneCursor(style: "bar", blinks: true))
        await Wait.until { pane.colorSchemes.last == .light }

        await look(nil)
        await Wait.until { terminal.palette == .drafting }
        #expect(pane.colors.last == TerminalPalette.drafting.paneColors)
        #expect(pane.cursors.last == FakePaneCursor(style: nil, blinks: true), "Ghostty's own cursor again")

        window.traitOverrides.userInterfaceStyle = .dark
        await Wait.until { pane.colors.last == TerminalPalette.copper.paneColors }
        #expect(pane.colorSchemes.last == .dark, "the app's side, with the app's own palette")
        await Wait.until { terminal.palette == .copper }
        #expect(Self.terminals(in: window).first === terminal, "the same terminal all along")
    }

    @Test("two sessions on two machines each keep the look of their own")
    internal func twoMachines() async throws {
        defer { world.remove() }
        try await world.attach()
        await look(FakeHostLook.light)
        await look(FakeHostLook.dark, machine: "m2")
        let sessions = world.graph.live.sessions
        #expect(sessions[SessionWorld.key]?.look == FakeHostLook.light)
        #expect(sessions[SessionKey(machineId: "m2", sessionId: "s1")]?.look == FakeHostLook.dark)
        await look(nil, machine: "m2")
        #expect(world.graph.live.sessions[SessionWorld.key]?.look == FakeHostLook.light)
        #expect(world.graph.live.sessions[SessionKey(machineId: "m2", sessionId: "s1")]?.look == nil)
    }

    @Test("the core takes the looks from the start, and each turn of the switch reaches it once")
    internal func theSwitch() async throws {
        defer { world.remove() }
        #expect(Self.uses(world.core) == [true])
        let model = SettingsModel(graph: world.graph)
        model.binding(\.hostLook).wrappedValue = false
        await Wait.until { Self.uses(world.core) == [true, false] }
        model.change { $0.keepScreenOn = true }
        model.change { $0.hostLook = true }
        await Wait.until { Self.uses(world.core) == [true, false, true] }
        try world.graph.settings.update { $0.hostLook = false }
        #expect(Self.uses(TestGraph(directory: world.test.directory).core).isEmpty, "off as the process starts")
    }

    @Test("a machine's look comes before the palette of Settings, and the app's own ground goes around it")
    internal func around() {
        let pinned = AppSettings(palette: .ghostty)
        #expect(TerminalLook(pinned, isDark: true).palette == .ghostty)
        #expect(!TerminalLook(pinned, isDark: true).isApart)
        #expect(TerminalLook(pinned, isDark: false).isApart, "a dark palette in a light app")
        let host = TerminalLook(pinned, isDark: true, host: FakeHostLook.dark)
        #expect(host.palette == .host(FakeHostLook.dark))
        #expect(host.isApart)
        #expect(!TerminalLook(AppSettings(), isDark: true).isApart)
        #expect(!TerminalLook(AppSettings(), isDark: false).isApart)
    }

    @Test("a veil's text reads whatever ground its machine chose", arguments: Appearance.allCases)
    internal func veil(appearance: Appearance) {
        let own = RGB(resolving: .systemBackground, in: appearance)
        let text = Palette.secondaryText.resolved(in: appearance)
        for ground in [RGB.white, .black] {
            let under = ground.mixed(with: own, by: PaneCovers.apartGround)
            #expect(Contrast.ratio(text, under) >= Contrast.text, "\(appearance): \(text) on \(under)")
        }
    }

    @Test("the focus bar shows on what its gutter stands on, also at a veil and a chat", arguments: Appearance.allCases)
    internal func focusBar(appearance: Appearance) {
        let tint = Palette.tint.resolved(in: appearance)
        let own = RGB(resolving: .systemBackground, in: appearance)
        let shown = ShownPane(client: FakePane())
        let ref = SessionWorld.pane("P1")
        let follower = PaneLive(role: .follower, isCovered: true)
        let open = PaneSpot(ref: ref, shown: shown, live: nil, failure: nil)
        let apart = [
            PaneSpot(ref: ref, shown: shown, live: follower, failure: nil),
            PaneSpot(ref: ref, shown: shown, live: nil, failure: nil, isChatView: true),
        ]
        // a ground in the middle, where a tint moved for it is lost on the app's own
        var gray = FakeHostLook.light
        gray.background = 0xFFA0_A0A0
        for host in [FakeHostLook.light, FakeHostLook.dark, gray] {
            let look = TerminalLook(AppSettings(), isDark: true, host: host)
            #expect(Contrast.ratio(look.bar(tint, of: open), look.palette.background) >= Contrast.graphic)
            for spot in apart {
                #expect(Contrast.ratio(look.bar(tint, of: spot), own) >= Contrast.graphic)
            }
        }
    }
}
