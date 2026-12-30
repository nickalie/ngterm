/// How the view wants its rows drawn: the palette's selection color, whether it has the focus (an unfocused terminal
/// shows its cursor as a hollow block), and whether its cursor is drawn (a blinking one is gone half the time).
public struct TerminalLook: Hashable, Sendable {
    /// The selection's fill, `0xAARRGGBB`, under text that keeps its own colors.
    public let selection: UInt32
    /// Whether the terminal has the focus.
    public let focused: Bool
    /// Whether the cursor is drawn.
    public let isCursorOn: Bool

    /// A look with the selection in `selection` and the focus `focused`, its cursor drawn when `isCursorOn`.
    public init(selection: UInt32, focused: Bool, isCursorOn: Bool = true) {
        self.selection = selection
        self.focused = focused
        self.isCursorOn = isCursorOn
    }
}
