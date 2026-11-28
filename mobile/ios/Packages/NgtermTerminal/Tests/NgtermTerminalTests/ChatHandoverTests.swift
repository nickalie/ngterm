import NgtermCoreFakes
import NgtermTerminal
import Testing
import UIKit

/// The keyboard's handover from a chat's prompt field: the session view moving the selection hands the keyboard on from
/// a chat as from a terminal, and only once; a session opened with a hardware keyboard attached hands its selected pane
/// the focus as it comes on.
@MainActor
@Suite("the keyboard handed on from a chat")
internal struct ChatHandoverTests {
    // two terminals in `window` typing through `keyboard`, neither drawn focused: a pane's under its chat and another's
    private static func terminals(in window: UIWindow, keyboard: TerminalKeyboard) -> [TerminalView] {
        (0..<2).map { _ in
            // a pane with a terminal, which takes input
            let pane = FakePane { since in RowBufferWriter(columns: 40, rows: 10, seq: since + 1).bytes() }
            let view = TerminalView(
                pane: pane,
                palette: .copper,
                textSize: TerminalRig.textSize,
                keyboard: keyboard
            )
            view.frame = CGRect(x: 0, y: 0, width: 390, height: 200)
            view.drawsFocused = false
            window.addSubview(view)
            return view
        }
    }

    // `terminal`'s pane is selected: it takes the handover waiting
    private static func comeOn(_ terminal: TerminalView) {
        terminal.drawsFocused = true
        #expect(terminal.isFirstResponder)
    }

    // `terminal` lets the keyboard go and its pane is no longer selected, so it hands nothing on
    private static func goOff(_ terminal: TerminalView) {
        _ = terminal.resignFirstResponder()
        terminal.drawsFocused = false
    }

    @Test("a chat's field with the keyboard hands it on once; with no terminal or chat holding it, nothing is handed")
    internal func handover() {
        let keyboard = TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
        keyboard.handOver()
        #expect(!keyboard.takeChatHandover(), "nothing had the keyboard")
        keyboard.chatField = "P1"
        keyboard.handOver()
        #expect(keyboard.takeChatHandover())
        #expect(!keyboard.takeChatHandover(), "taken once")
        keyboard.chatField = nil
        keyboard.handOver()
        #expect(!keyboard.takeChatHandover(), "a chat that let its field go hands nothing on")
    }

    @Test("a session opened with a hardware keyboard attached gives its selected chat the focus, once")
    internal func newSession() {
        let keyboard = TerminalKeyboard(hardware: HardwareKeyboard(fixed: true))
        keyboard.handOver()
        #expect(keyboard.takeChatHandover(), "a handover with nothing holding the keyboard keeps the session's own")
        #expect(!keyboard.takeChatHandover(), "taken once")
    }

    @Test("a pane turned to its terminal gives it the chat field's keyboard at once; with no terminal yet, it waits")
    internal func turnedToTerminal() throws {
        let window = try TestWindow.make(CGRect(x: 0, y: 0, width: 390, height: 400))
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        let keyboard = TerminalKeyboard(hardware: HardwareKeyboard(fixed: false))
        let terminals = Self.terminals(in: window, keyboard: keyboard)
        let under = terminals[0]

        keyboard.chatField = "prompt"
        keyboard.handOver(to: under.pane)
        #expect(under.isFirstResponder, "the terminal under the chat, before it is drawn focused")
        #expect(under.softKeyboardWanted, "the field had the soft keyboard")
        #expect(keyboard.target === under)
        #expect(!terminals[1].isFirstResponder)
        #expect(keyboard.chatField == nil, "the terminal has the keyboard now, not the field")
        #expect(!keyboard.takeChatHandover(), "taken once")
        under.insertText("l")
        let pane = try #require(under.pane as? FakePane)
        #expect(pane.inputs.contains(.typed("l")), "a key typed before the view draws it focused went nowhere")

        // the pane's terminal isn't on screen yet: the handover waits for it
        _ = under.resignFirstResponder()
        keyboard.chatField = "prompt"
        keyboard.handOver(to: FakePane())
        #expect(keyboard.target == nil)
        #expect(keyboard.takeChatHandover(), "left for the terminal as it comes on")
    }

    @Test("with a hardware keyboard, a pane turned to its terminal takes the chat field's focus, no soft keyboard")
    internal func turnedToTerminalWithHardwareKeyboard() throws {
        let window = try TestWindow.make(CGRect(x: 0, y: 0, width: 390, height: 400))
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        let hardware = HardwareKeyboard(fixed: true)
        let keyboard = TerminalKeyboard(hardware: hardware)
        let terminals = Self.terminals(in: window, keyboard: keyboard)
        let field = UITextField(frame: CGRect(x: 0, y: 300, width: 390, height: 40))
        window.addSubview(field)
        #expect(field.becomeFirstResponder())
        let under = terminals[0]

        keyboard.chatField = "prompt"
        keyboard.handOver(to: under.pane)
        #expect(under.isFirstResponder, "the field holding the first responder kept the terminal from its focus")
        #expect(!under.softKeyboardWanted, "each hardware key would reopen a soft keyboard left open")
        #expect(keyboard.target === under)
        under.insertText("l")
        let pane = try #require(under.pane as? FakePane)
        #expect(pane.inputs.contains(.typed("l")))

        // the pane's terminal isn't on screen yet: the handover waits for it
        _ = under.resignFirstResponder()
        under.drawsFocused = false
        keyboard.chatField = "prompt"
        keyboard.handOver(to: FakePane())
        #expect(keyboard.takeChatHandover(), "left for the terminal as it comes on")

        let next = terminals[1]
        // the hardware keyboard goes before the pane's terminal comes on, the chat not told yet that its field let go
        keyboard.chatField = "prompt"
        keyboard.handOver(to: FakePane())
        hardware.update(attached: false)
        Self.comeOn(next)
        #expect(next.softKeyboardWanted, "no keyboard at all would be left to type with")
        Self.goOff(next)

        // it goes and comes back before the terminal comes on
        hardware.update(attached: true)
        keyboard.chatField = "prompt"
        keyboard.handOver(to: FakePane())
        keyboard.chatField = nil
        hardware.update(attached: false)
        hardware.update(attached: true)
        Self.comeOn(next)
        #expect(!next.softKeyboardWanted, "each hardware key would reopen a soft keyboard left open")
        Self.goOff(next)

        // the field had the soft keyboard, and a hardware keyboard comes before the terminal comes on
        hardware.update(attached: false)
        keyboard.chatField = "prompt"
        keyboard.handOver(to: FakePane())
        keyboard.chatField = nil
        hardware.update(attached: true)
        Self.comeOn(next)
        #expect(!next.softKeyboardWanted, "each hardware key would reopen a soft keyboard left open")
    }
}
