import NgtermCore
import NgtermDesign

extension TerminalPalette {
    /// The palette as the pane's colors: the ground, the text, the cursor (none for a machine's that follows its text)
    /// and the 16 ANSI colors; the selection is the view's to draw.
    public var paneColors: PaneColors {
        let drawn: RGB? = if let host { host.color } else { cursor }
        return PaneColors(
            foreground: foreground.argb,
            background: background.argb,
            cursor: drawn?.argb,
            palette: ansi.map(\.argb)
        )
    }

    /// The side a program that asks is told, in the dark appearance when `isDark`: a machine's palette has its own,
    /// the app's follow the app.
    public func side(inDark isDark: Bool) -> PaneColorScheme {
        (host == nil ? isDark : self.isDark) ? .dark : .light
    }
}

extension PaneClient {
    /// Gives the pane the colors of `palette` with the side `scheme`, and its machine's cursor or Ghostty's.
    public func setLook(_ palette: TerminalPalette, scheme: PaneColorScheme) {
        // a pane with no terminal gives its next one these anyway
        try? setColors(colors: palette.paneColors, scheme: scheme)
        try? setCursor(style: palette.host?.style, blink: palette.host?.blinks)
    }
}
