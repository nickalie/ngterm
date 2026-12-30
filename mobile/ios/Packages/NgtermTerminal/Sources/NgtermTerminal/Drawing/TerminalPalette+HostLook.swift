import NgtermCore
import NgtermDesign

extension TerminalPalette {
    // how far the selection may move from the ground toward the text, the farthest first
    private static let farthestSelection = 0.25
    private static let fartherSelection = 0.2
    private static let nearerSelection = 0.15
    private static let nearestSelection = 0.1

    /// The palette of a session's machine, from the `look` it sends (mobile/android's `hostPalette`).
    ///
    /// A color it leaves out is Ghostty's default, as in the machine's own terminal. The machine sends no selection
    /// color: it is the ground moved toward the text, as far as the text still reads on it.
    public static func host(_ look: HostLook) -> Self {
        let background = look.background.map(RGB.init(argb:)) ?? ghostty.background
        let foreground = look.foreground.map(RGB.init(argb:)) ?? ghostty.foreground
        let cursor = look.cursor.map(RGB.init(argb:))
        let ansi = ghostty.ansi.enumerated().map { slot, color in
            let sent = look.palette.indices.contains(slot) ? look.palette[slot] : nil
            return sent.map(RGB.init(argb:)) ?? color
        }
        return Self(
            id: "host",
            background: background,
            foreground: foreground,
            cursor: (cursor ?? foreground).readable(on: [background], minimum: Contrast.graphic),
            selectionBackground: selection(on: background, under: foreground),
            ansi: ansi,
            host: HostCursor(color: cursor, style: look.cursorStyle, blinks: look.cursorBlink ?? true)
        )
    }

    private static func selection(on background: RGB, under foreground: RGB) -> RGB {
        let steps = [farthestSelection, fartherSelection, nearerSelection].map { step in
            background.mixed(with: foreground, by: step)
        }
        let readable = steps.first { Contrast.ratio(foreground, $0) >= Contrast.text }
        return readable ?? background.mixed(with: foreground, by: nearestSelection)
    }
}
