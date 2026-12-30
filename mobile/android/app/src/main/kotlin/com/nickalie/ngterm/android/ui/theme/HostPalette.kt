package com.nickalie.ngterm.android.ui.theme

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import com.nickalie.ngterm.core.ffi.HostLook

/**
 * The palette of a session's machine, from the [look] it sends. A color it leaves out is Ghostty's default, as in the
 * machine's own terminal. The machine sends no selection color: it is the ground moved toward the text, as far as the
 * text still reads on it.
 */
fun hostPalette(look: HostLook): TerminalPalette {
    val background = look.background?.toColor() ?: GhosttyTerminal.background
    val foreground = look.foreground?.toColor() ?: GhosttyTerminal.foreground
    val cursor = look.cursor?.toColor()
    return TerminalPalette(
        id = "host",
        background = background,
        foreground = foreground,
        cursor = readableOn(cursor ?: foreground, background, GRAPHIC_CONTRAST),
        selectionBackground = selectionOn(background, foreground),
        ansi = GhosttyTerminal.ansi.mapIndexed { slot, color -> look.palette.getOrNull(slot)?.toColor() ?: color },
        host = HostCursor(cursor, look.cursorStyle, look.cursorBlink),
    )
}

/** The palette of a session's terminals: its machine's [look], or the theme's when the machine sends none. */
@Composable
fun terminalPalette(look: HostLook?): TerminalPalette =
    remember(look) { look?.let(::hostPalette) } ?: NgtermTheme.terminal

/** Whether white reads better than black on [background]: the side a program that asks is told. */
val TerminalPalette.dark: Boolean
    get() = contrastRatio(Color.White, background) >= contrastRatio(Color.Black, background)

private fun UInt.toColor() = Color(toInt())

private fun selectionOn(
    background: Color,
    foreground: Color,
): Color {
    val steps = SELECTION_STEPS.map { lerp(background, foreground, it) }
    return steps.firstOrNull { contrastRatio(foreground, it) >= TEXT_CONTRAST } ?: steps.last()
}

private val SELECTION_STEPS = listOf(0.25f, 0.2f, 0.15f, 0.1f)
