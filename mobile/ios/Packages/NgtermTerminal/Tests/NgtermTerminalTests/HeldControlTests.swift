import NgtermCore
import NgtermCoreFakes
import NgtermTerminal
import Testing
import UIKit

/// The extra keys' Ctrl held for a key: it goes with every key there is, on a Latin layout.
@MainActor
@Suite("a held Ctrl")
internal struct HeldControlTests {
    // a rig whose view is its keyboard's target, as the first responder would be
    private static func rig() -> TerminalRig {
        let rig = TerminalRig(clipboard: nil)
        rig.view.keyboard.target = rig.view
        return rig
    }

    private static func press(_ name: String, _ mods: UInt8) -> PaneKey {
        KeyMapping.named(name, mods: mods)
    }

    private static func presses(_ inputs: [FakeInput]) -> [PaneKey] {
        inputs.compactMap { input in
            if case .key(let key) = input, key.action != .release {
                return key
            }
            return nil
        }
    }

    @Test("an armed Ctrl goes with every key, the soft keyboard's Return and delete too")
    internal func controlOnEveryKey() {
        let rig = Self.rig()
        let bar = rig.view.keyboard.bar
        for key in ExtraKey.allCases {
            let expected: PaneKey
            switch key.action {
            case .press(let name, _):
                expected = Self.press(name, KeyMapping.control)

            case .type(let text):
                expected = KeyMapping.forText(text, mods: KeyMapping.control)

            case .hold, .softKeyboard:
                continue
            }
            let before = rig.inputs.count
            bar.press(.control)
            bar.touch(key)
            bar.lift(key)
            #expect(Self.presses(rig.inputs(after: before)) == [expected])
        }
        let before = rig.inputs.count
        bar.press(.control)
        rig.view.insertText("\n")
        bar.press(.control)
        rig.view.deleteBackward()
        #expect(
            Self.presses(rig.inputs(after: before)) == [
                Self.press("enter", KeyMapping.control), Self.press("backspace", KeyMapping.control),
            ]
        )
    }

    @Test("a held Ctrl swaps in a Latin layout, and every layout the user has comes back after its key")
    internal func latinForControl() {
        let rig = Self.rig()
        let keyboard = rig.view.keyboard
        #expect(rig.view.keyboardType == .default)
        keyboard.toggle(.control)
        #expect(rig.view.keyboardType == .asciiCapable)
        let other = TerminalRig(clipboard: nil, keyboard: keyboard)
        keyboard.target = other.view
        #expect(other.view.keyboardType == .asciiCapable, "the terminal that takes the keyboard meanwhile")
        other.view.insertText("c")
        #expect(other.view.keyboardType == .default)
        keyboard.toggle(.alt)
        #expect(other.view.keyboardType == .default, "Alt goes with any letter")
    }
}
