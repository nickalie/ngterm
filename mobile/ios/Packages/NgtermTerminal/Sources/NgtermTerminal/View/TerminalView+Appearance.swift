import NgtermCore
import NgtermDesign

extension TerminalView {
    /// Whether typing may go here: nothing covers the terminal. A covered one's cursor doesn't blink.
    public var takesInput: Bool {
        get { blink.takesInput }
        set { blink.takesInput = newValue }
    }

    /// Draws in `palette` and gives it to the pane with the side `scheme`, which its terminal reports to programs that
    /// ask: the app's, or that of a machine's palette.
    ///
    /// The two go out together, so a program hears of one change. The same ones given again send nothing.
    public func setPalette(_ palette: TerminalPalette, scheme: PaneColorScheme) {
        let isOtherSide = scheme != self.scheme
        self.scheme = scheme
        if palette != self.palette {
            self.palette = palette
        } else if isOtherSide {
            sendLook()
        }
    }

    /// Gives the pane the palette's colors with the side it reports, and its machine's cursor or Ghostty's.
    internal func sendLook() {
        // a pane with no terminal gives its next one these anyway
        try? pane.setColors(colors: palette.paneColors, scheme: scheme)
        try? pane.setCursor(style: palette.host?.style, blink: palette.host?.blinks)
    }
}
