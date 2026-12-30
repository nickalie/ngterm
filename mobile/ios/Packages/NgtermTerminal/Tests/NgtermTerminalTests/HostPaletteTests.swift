import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import NgtermTerminal
import Testing

/// The palette made of the look a machine sends (mobile/android's `HostPaletteTest`).
@Suite("the palette of a session's machine")
internal struct HostPaletteTests {
    private static let empty = HostLook(
        foreground: nil,
        background: nil,
        cursor: nil,
        palette: [],
        cursorStyle: nil,
        cursorBlink: nil
    )

    // a look of `ink` on `ground`, all else left out
    private static func look(ink: UInt32, ground: UInt32) -> HostLook {
        var look = empty
        look.foreground = ink
        look.background = ground
        return look
    }

    @Test("the colors and the cursor a machine sends are the pane's")
    internal func sent() {
        let light = TerminalPalette.host(FakeHostLook.light)
        let colors = light.paneColors
        #expect(colors.foreground == FakeHostLook.light.foreground)
        #expect(colors.background == FakeHostLook.light.background)
        #expect(colors.cursor == FakeHostLook.light.cursor)
        #expect(colors.palette == FakeHostLook.light.palette.compactMap(\.self))
        #expect(light.host == HostCursor(color: "#dc322f", style: "bar", blinks: true))
        #expect(!light.isDark)
        let dark = TerminalPalette.host(FakeHostLook.dark)
        #expect(dark.host == HostCursor(color: nil, style: "underline", blinks: false))
        #expect(dark.paneColors.cursor == nil, "the cursor follows the text under it")
        #expect(dark.isDark)
    }

    @Test("a color the machine leaves out is Ghostty's, and so is a cursor it says nothing of")
    internal func leftOut() {
        let palette = TerminalPalette.host(Self.empty)
        #expect(palette.background == TerminalPalette.ghostty.background)
        #expect(palette.foreground == TerminalPalette.ghostty.foreground)
        #expect(palette.ansi == TerminalPalette.ghostty.ansi)
        #expect(palette.host == HostCursor())
        var partial = Self.empty
        partial.palette = [nil, 0xFF12_3456]
        let ansi = TerminalPalette.host(partial).ansi
        #expect(ansi[0] == TerminalPalette.ghostty.ansi[0])
        #expect(ansi[1] == "#123456")
        #expect(ansi[2...] == TerminalPalette.ghostty.ansi[2...])
    }

    @Test("the text reads on the selection, and the handles show on the ground", arguments: [true, false])
    internal func readable(isLight: Bool) {
        // Solarized Light's own text is 4.1:1 on its ground: the selection then stays as near to the ground as it may
        let look = isLight ? Self.look(ink: 0xFF1B_2226, ground: 0xFFFD_F6E3) : FakeHostLook.dark
        let palette = TerminalPalette.host(look)
        #expect(Contrast.ratio(palette.foreground, palette.selectionBackground) >= Contrast.text)
        #expect(palette.selectionBackground != palette.background)
        #expect(Contrast.ratio(palette.cursor, palette.background) >= Contrast.graphic)
    }

    @Test("text faint on its own ground keeps the nearest selection, and a cursor in the ground's color a handle")
    internal func faint() {
        var look = Self.look(ink: 0xFF77_7777, ground: 0xFFFF_FFFF)
        look.cursor = 0xFFFF_FFFF
        let palette = TerminalPalette.host(look)
        #expect(palette.selectionBackground == palette.background.mixed(with: palette.foreground, by: 0.1))
        #expect(palette.paneColors.cursor == 0xFFFF_FFFF, "the terminal draws the machine's own")
        #expect(Contrast.ratio(palette.cursor, palette.background) >= Contrast.graphic)
    }

    @Test("the app's own palettes have no machine's cursor, and know their side")
    internal func own() {
        #expect(TerminalPalette.builtIn.allSatisfy { $0.host == nil })
        #expect(TerminalPalette.builtIn.map(\.isDark) == [true, false, true])
        #expect(TerminalPalette.copper.paneColors.cursor == TerminalPalette.copper.cursor.argb)
    }
}
