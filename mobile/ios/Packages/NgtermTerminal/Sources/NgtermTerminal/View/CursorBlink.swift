import NgtermDesign
import UIKit

/// The blink of a machine's cursor (mobile/android's `rememberCursorOn`): it goes and comes, and each new frame shows
/// it again, so it stays while the user types.
///
/// It blinks only while typing goes to its terminal (the first responder of the key window, drawn focused, with no
/// cover over it, in the scene that has the input) and the terminal has it blink. Reduce Motion keeps it on, and so
/// does a palette of the app's own.
@preconcurrency
@MainActor
internal final class CursorBlink {
    private weak var view: TerminalView?
    private var timer: Timer?
    private var observers: [any NSObjectProtocol] = []

    /// Whether the cursor is drawn now.
    internal private(set) var isOn = true
    /// Whether nothing covers the terminal.
    internal var takesInput = true {
        didSet {
            if takesInput != oldValue {
                restart()
            }
        }
    }

    /// Whether what moves on its own stands still: Reduce Motion, unless a test gives its own.
    internal var isStill: @MainActor () -> Bool = { UIAccessibility.isReduceMotionEnabled }

    /// Whether the window's scene is in front, unless a test gives its own: a window stays its scene's key window in
    /// the background.
    internal var isInFront: @MainActor (UIWindow) -> Bool = { window in
        window.windowScene.map { $0.activationState == .foregroundActive } ?? true
    }

    /// Whether it goes and comes now.
    internal var isBlinking: Bool {
        timer != nil
    }

    private var isWanted: Bool {
        guard takesInput, !isStill(), let view, view.palette.host != nil, view.drawsFocused else {
            return false
        }
        guard view.isFirstResponder, let window = view.window, window.isKeyWindow, isInFront(window) else {
            return false
        }
        // of two scenes side by side, the one that typing doesn't go to has the inactive appearance
        guard view.traitCollection.activeAppearance != .inactive, let cursor = view.screen.header?.cursor else {
            return false
        }
        return cursor.shown && cursor.blinking
    }

    /// The blink of the cursor of `view`.
    internal init(view: TerminalView) {
        self.view = view
        let names = [
            UIWindow.didBecomeKeyNotification,
            UIWindow.didResignKeyNotification,
            UIScene.didActivateNotification,
            UIScene.didEnterBackgroundNotification,
            UIAccessibility.reduceMotionStatusDidChangeNotification,
        ]
        let center = NotificationCenter.default
        for name in names {
            let observer = center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.restart()
                }
            }
            observers.append(observer)
        }
        view.registerForTraitChanges([UITraitActiveAppearance.self]) { (view: TerminalView, _: UITraitCollection) in
            view.blink.restart()
        }
    }

    /// Shows the cursor, and has it blink from now on if it may.
    internal func restart() {
        timer?.invalidate()
        timer = nil
        turn(on: true)
        guard isWanted else {
            return
        }
        let made = Timer(timeInterval: Motion.cursorBlink, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.flip()
            }
        }
        RunLoop.main.add(made, forMode: .common)
        timer = made
    }

    /// Half a blink is over: the cursor goes, or comes back.
    internal func flip() {
        turn(on: !isOn)
    }

    private func turn(on isDrawn: Bool) {
        guard isDrawn != isOn else {
            return
        }
        isOn = isDrawn
        if let view, let cursor = view.screen.header?.cursor {
            view.redraw(rows: [cursor.row])
        }
    }

    isolated deinit {
        timer?.invalidate()
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
    }
}
