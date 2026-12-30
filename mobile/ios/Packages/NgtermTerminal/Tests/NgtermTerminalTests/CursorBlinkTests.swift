import NgtermCoreFakes
import NgtermDesign
import Testing
import UIKit

@testable import NgtermTerminal

/// The cursor of a machine's look goes and comes as Ghostty's does, only where typing goes, and not with Reduce Motion
/// (mobile/android's `TerminalCursorBlinkTest`).
@MainActor
@Suite("the blink of a machine's cursor")
internal struct CursorBlinkTests {
    // a terminal in a key window, its keyboard taken, with what its frames show
    @MainActor
    private struct Bench {
        let window: UIWindow
        let view: TerminalView
        let blinking: Locked<Bool>

        init(palette: TerminalPalette) throws {
            let blinks = Locked(true)
            blinking = blinks
            let pane = FakePane { since in
                RowBufferWriter(
                    columns: 8,
                    rows: 2,
                    seq: since + 1,
                    cursor: FakeCursor(column: 1, row: 0, blinking: blinks.value)
                )
                .text(0, "$")
                .bytes()
            }
            let frame = CGRect(x: 0, y: 0, width: 200, height: 60)
            window = try TestWindow.make(frame)
            view = TerminalView(
                pane: pane,
                palette: palette,
                textSize: 13,
                clipboard: MemoryClipboard(nil),
                keyboard: TerminalKeyboard(hardware: HardwareKeyboard(fixed: true))
            )
            view.frame = frame
            view.blink.isStill = { false }
            view.traitOverrides.activeAppearance = .active
            window.addSubview(view)
            window.makeKeyAndVisible()
            view.drawFrame()
            view.focus()
            #expect(window.isKeyWindow)
            #expect(view.isFirstResponder)
        }

        // what the terminal draws now
        func drawn() -> Data? {
            view.displayNow()
            return UIGraphicsImageRenderer(bounds: view.bounds).image { context in
                view.layer.render(in: context.cgContext)
            }
            .pngData()
        }
    }

    private static func bench(_ palette: TerminalPalette = .host(FakeHostLook.light)) throws -> Bench {
        try Bench(palette: palette)
    }

    @Test("the cursor goes and comes on its own, and nothing else changes")
    internal func goesAndComes() async throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        let shown = bench.drawn()
        #expect(bench.view.blink.isBlinking)
        await Eventually.until { !bench.view.blink.isOn }
        #expect(bench.drawn() != shown, "the cursor is gone")
        await Eventually.until { bench.view.blink.isOn }
        #expect(bench.drawn() == shown)
    }

    @Test("a new frame shows the cursor again, and a program stops the blink")
    internal func frames() throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        bench.view.blink.flip()
        #expect(!bench.view.blink.isOn)
        bench.view.drawFrame()
        #expect(bench.view.blink.isOn)
        #expect(bench.view.blink.isBlinking)
        bench.blinking.value = false
        bench.view.drawFrame()
        #expect(!bench.view.blink.isBlinking, "DECSCUSR's steady cursor wins")
        #expect(bench.view.blink.isOn)
    }

    @Test("it blinks only where typing goes: selected, uncovered, with the keyboard")
    internal func onlyWhereTypingGoes() throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        let view = bench.view
        view.blink.takesInput = false
        #expect(!view.blink.isBlinking, "covered")
        view.blink.takesInput = true
        #expect(view.blink.isBlinking)
        view.blink.flip()
        view.drawsFocused = false
        #expect(!view.blink.isBlinking, "another pane is selected")
        #expect(view.blink.isOn, "and its hollow cursor stays")
        view.drawsFocused = true
        #expect(view.blink.isBlinking)
        _ = view.resignFirstResponder()
        #expect(!view.blink.isBlinking, "no keyboard")
        view.focus()
        #expect(view.blink.isBlinking)
        view.removeFromSuperview()
        #expect(!view.blink.isBlinking, "off the screen")
    }

    @Test("it stands still in the background, and blinks again in front")
    internal func background() async throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        let isInFront = Locked(false)
        bench.view.blink.isInFront = { _ in isInFront.value }
        bench.view.blink.flip()
        NotificationCenter.default.post(name: UIScene.didEnterBackgroundNotification, object: nil)
        await Eventually.until { !bench.view.blink.isBlinking }
        #expect(bench.view.blink.isOn)
        isInFront.value = true
        NotificationCenter.default.post(name: UIScene.didActivateNotification, object: nil)
        await Eventually.until { bench.view.blink.isBlinking }
    }

    @Test("of two windows side by side, only the one with the input blinks")
    internal func otherWindow() async throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        bench.view.traitOverrides.activeAppearance = .inactive
        await Eventually.until { !bench.view.blink.isBlinking }
        #expect(bench.view.blink.isOn)
        bench.view.traitOverrides.activeAppearance = .active
        await Eventually.until { bench.view.blink.isBlinking }
    }

    @Test("Reduce Motion keeps the cursor on, from the moment it is set")
    internal func reduceMotion() async throws {
        let bench = try Self.bench()
        defer { bench.window.isHidden = true }
        let isStill = Locked(true)
        bench.view.blink.isStill = { isStill.value }
        bench.view.blink.flip()
        let changed = UIAccessibility.reduceMotionStatusDidChangeNotification
        NotificationCenter.default.post(name: changed, object: nil)
        await Eventually.until { !bench.view.blink.isBlinking }
        #expect(bench.view.blink.isOn)
        isStill.value = false
        NotificationCenter.default.post(name: changed, object: nil)
        await Eventually.until { bench.view.blink.isBlinking }
    }

    @Test("the app's own cursor never blinks, and a machine's look that goes takes its blink with it")
    internal func ownPalette() throws {
        let bench = try Self.bench(.copper)
        defer { bench.window.isHidden = true }
        #expect(!bench.view.blink.isBlinking)
        bench.view.palette = .host(FakeHostLook.light)
        #expect(bench.view.blink.isBlinking)
        bench.view.palette = .copper
        #expect(!bench.view.blink.isBlinking)
    }
}
