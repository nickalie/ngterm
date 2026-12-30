import NgtermCore
import UIKit

extension TerminalView {
    /// The app's chords (``TerminalShortcut``) as key commands: the text size's always, a move while the session view
    /// gives it an action.
    internal var shortcutCommands: [UIKeyCommand] {
        TerminalShortcut.listed
            .filter { $0.isTextSize || keyboard.shortcuts.action(for: $0) != nil }
            .flatMap { $0.keyCommands(action: #selector(runKeyCommand)) }
    }

    /// The terminal became the first responder (`became`): every key goes here now.
    internal func tookKeyboard(_ became: Bool) -> Bool {
        if became {
            keyboard.target = self
            keyboard.refreshBar()
            blink.restart()
            onSelect?()
        }
        return became
    }

    /// ``drawsFocused`` is about to become `next`: a terminal the selection leaves finishes its composition while it
    /// still types, and lets the program's held keys go, their repeat stopping; a chord held (the one that moved the
    /// selection) stays the app's.
    ///
    /// One with the keyboard leaves it for what is drawn focused next: another pane, or its own pane's chat, shown
    /// over it.
    internal func focusWillMove(drawingFocused next: Bool) {
        if drawsFocused, !next {
            if keyboard.target === self {
                keyboard.handOver()
            }
            commitComposition()
            for key in heldKeys.letGoProgramKeys() {
                send(key: KeyMapping.key(key, as: .release))
            }
        }
    }

    /// ``drawsFocused`` changed from `before`: the cursor is drawn anew, and a terminal drawn focused takes the focus
    /// handed over.
    internal func focusMoved(drawnFocused before: Bool) {
        if drawsFocused != before, let cursor = screen.header?.cursor {
            redraw(rows: [cursor.row])
            blink.restart()
        }
        takeHandover()
    }

    /// The terminal drawn focused (the selected pane) in a window takes the focus the last selected one handed over,
    /// opening the soft keyboard if that one had it open; the one that has the keyboard leaves it for the next pane.
    internal func takeHandover() {
        takeHandover(comingOn: false)
    }

    /// The terminal came into a window: it takes the handover as ``takeHandover()``, one SwiftUI put there
    /// (``comesOnInViewUpdates``) once that view update is over.
    internal func takeHandoverInWindow() {
        if comesOnInViewUpdates {
            keyboard.takeAfterViewUpdate()
        } else {
            takeHandover()
        }
    }

    /// As ``takeHandover()``, for a terminal about to be drawn focused too (`comingOn`: its pane turns from its chat
    /// to it), which is drawn focused as it takes the keyboard, so the keys typed before the view changes reach it.
    internal func takeHandover(comingOn: Bool) {
        guard
            drawsFocused || comingOn,
            let window,
            keyboard.target !== self,
            let handover = keyboard.takeHandover(in: window)
        else {
            return
        }
        drawsFocused = true
        focus(showingKeyboard: handover == .withKeyboard || (handover == .fieldFocus && !keyboard.hardware.isAttached))
    }

    /// The terminal let the first responder go (`resigned`), or isn't it: the keys held are let go, the keys go
    /// nowhere, and the next focus opens the soft keyboard only if it is a tap.
    internal func letKeyboardGo(_ resigned: Bool) -> Bool {
        if resigned || !isFirstResponder {
            softKeyboardWanted = false
            blink.restart()
            for key in heldKeys.letGoAll() {
                send(key: KeyMapping.key(key, as: .release))
            }
            if keyboard.target === self {
                keyboard.target = nil
            }
        }
        return resigned
    }

    /// The presses of `presses` that `taken` doesn't take, which go on to the text system.
    internal func untaken(_ presses: Set<UIPress>, by taken: (KeyStroke) -> Bool) -> Set<UIPress> {
        presses.filter { press in
            press.key.map { !taken(KeyStroke($0)) } ?? true
        }
    }

    /// A hardware key went down: whether it is taken here, rather than left to the text system.
    ///
    /// An app chord runs (where no key command ran it already); while an input method composes, every key is its own;
    /// a special key or a chord goes to the program with the sticky modifiers, repeating while held; a modifier key
    /// goes to the program and the system both; what types plainly is the text system's, which types it through
    /// ``insertText(_:)``. A terminal not drawn focused (one the selection has left) runs the chords alone.
    public func keyDown(_ stroke: KeyStroke) -> Bool {
        if let shortcut = TerminalShortcut.matching(stroke), run(shortcut) {
            heldKeys.hold(stroke.code, as: .chord)
            return true
        }
        guard !textInput.isComposing else {
            return false
        }
        let route = KeyMapping.route(stroke)
        guard drawsFocused else {
            // the program's keys go nowhere, and what the text system types goes nowhere through insertText
            return route == .key
        }
        switch route {
        case .text, .system:
            return false

        case .modifier:
            let key = KeyMapping.key(stroke)
            send(key: key)
            heldKeys.hold(stroke.code, as: .program(key, shared: true))
            return false

        case .key:
            var key = KeyMapping.key(stroke)
            key.mods |= keyboard.takeSticky()
            send(key: key)
            heldKeys.hold(stroke.code, as: .program(key, shared: false))
            heldKeys.repeatKey(stroke.code) { [weak self] in
                self?.send(key: KeyMapping.key(key, as: .repeat))
            }
            return true
        }
    }

    /// A hardware key was let go: whether it was taken here.
    ///
    /// The program hears of a key it got, with the modifiers it was pressed with.
    public func keyUp(_ stroke: KeyStroke) -> Bool {
        switch heldKeys.letGo(stroke.code) {
        case .chord:
            return true

        case .program(let key, let shared):
            send(key: KeyMapping.key(key, as: .release))
            return !shared

        case nil:
            return false
        }
    }

    /// Runs `shortcut`: a text size step, or the session view's move; false for a move it gave no action, which is the
    /// program's chord then.
    @discardableResult
    public func run(_ shortcut: TerminalShortcut) -> Bool {
        let sizes = TerminalPointer.textSizes
        switch shortcut {
        case .bigger:
            textSize = min(textSize + 1, sizes.upperBound)

        case .smaller:
            textSize = max(textSize - 1, sizes.lowerBound)

        case .resetSize:
            textSize = defaultTextSize

        case .nextPane, .previousPane, .nextSession, .previousSession:
            guard let action = keyboard.shortcuts.action(for: shortcut) else {
                return false
            }
            action()
        }
        return true
    }

    /// Closes the soft keyboard, keeping the focus: the extra keys stay at the screen's foot.
    public func hideSoftKeyboard() {
        guard softKeyboardWanted else {
            return
        }
        softKeyboardWanted = false
        reloadInputViews()
        keyboard.refreshBar()
    }

    /// Sends `key` to the program; a pane with no terminal now drops it.
    internal func send(key: PaneKey) {
        _ = try? pane.key(key: key)
    }

    /// Types `text` into the program.
    internal func send(text: String) {
        _ = try? pane.typeText(text: text)
    }

    /// Presses `key` and lets it go.
    internal func pressKey(_ key: PaneKey) {
        send(key: key)
        send(key: KeyMapping.key(key, as: .release))
    }

    @objc
    private func runKeyCommand(_ command: UIKeyCommand) {
        if let shortcut = TerminalShortcut.of(command) {
            run(shortcut)
        }
    }
}
