package com.nickalie.ngterm.android.ui.theme

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import com.nickalie.ngterm.android.DarkHostLook
import com.nickalie.ngterm.android.LightHostLook
import com.nickalie.ngterm.android.ui.components.VEIL_ALPHA
import com.nickalie.ngterm.android.ui.terminal.toPaneColors
import com.nickalie.ngterm.core.ffi.HostLook
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A machine's look as the terminal's palette, and what stands on or around its ground. */
class HostPaletteTest {
    private val none = HostLook(null, null, null, emptyList(), null, null)
    private val looks = mapOf("light" to LightHostLook, "dark" to DarkHostLook, "empty" to none)

    // the app's two sides, each with its accent
    private val sides = mapOf("dark app" to DarkScheme, "light app" to LightScheme)

    private fun assertContrast(
        what: String,
        color: Color,
        ground: Color,
        minimum: Float = TEXT_CONTRAST,
    ) {
        val ratio = contrastRatio(color, ground)
        assertTrue("$what: $ratio < $minimum", ratio >= minimum)
    }

    @Test
    fun theTerminalStartsFromTheMachinesColorsAndCursor() {
        val light = hostPalette(LightHostLook)
        val colors = light.toPaneColors()
        assertEquals(LightHostLook.foreground, colors.foreground)
        assertEquals(LightHostLook.background, colors.background)
        assertEquals(LightHostLook.cursor, colors.cursor)
        assertEquals(LightHostLook.palette, colors.palette)
        assertEquals("bar" to null, light.host?.run { style to blink })

        val dark = hostPalette(DarkHostLook)
        assertNull("the cursor follows its text", dark.toPaneColors().cursor)
        assertEquals("underline" to false, dark.host?.run { style to blink })
    }

    @Test
    fun aColorTheMachineLeavesOutIsGhosttysAsOnTheMachine() {
        val ghostty = GhosttyTerminal.toPaneColors()
        assertEquals(ghostty.copy(cursor = null), hostPalette(none).toPaneColors())
        val one = hostPalette(none.copy(palette = listOf(null, 0xFF112233u))).toPaneColors().palette
        assertEquals(ghostty.palette[0], one[0])
        assertEquals(0xFF112233u, one[1])
        assertEquals(TerminalPalette.ANSI_COLORS, one.size)
    }

    @Test
    fun theSideAProgramIsToldIsTheGroundsOwn() {
        assertFalse(hostPalette(LightHostLook).dark)
        assertTrue(hostPalette(DarkHostLook).dark)
    }

    @Test
    fun selectedTextAndTheHandlesReadOnTheMachinesGround() {
        // the light one's own text is under the minimum on its own ground, so none on a selection can reach it
        val ink = LightHostLook.copy(foreground = 0xFF073642u)
        val readable = looks - "light" + ("ink" to ink)
        for ((name, look) in readable) {
            val palette = hostPalette(look)
            assertContrast("$name selection", palette.foreground, palette.selectionBackground)
        }
        for ((name, look) in looks) {
            val palette = hostPalette(look)
            assertContrast("$name handles", palette.cursor, palette.background, GRAPHIC_CONTRAST)
            assertTrue("$name selection shows", palette.selectionBackground != palette.background)
        }
        // a cursor in the ground's own color still leaves handles to see
        val hidden = hostPalette(LightHostLook.copy(cursor = LightHostLook.background))
        assertContrast("hidden cursor", hidden.cursor, hidden.background, GRAPHIC_CONTRAST)
    }

    @Test
    fun whatTheAppPutsOverTheMachinesGroundReadsOnEitherSide() {
        val ends = mapOf("black" to Color.Black, "white" to Color.White)
        val grounds = looks.mapValues { hostPalette(it.value).background } + ends
        for ((side, scheme) in sides) {
            for ((name, ground) in grounds) {
                val veil = scheme.surface.copy(alpha = VEIL_ALPHA).compositeOver(ground)
                assertContrast("$side, $name: a cover's title", scheme.onSurface, veil)
                assertContrast("$side, $name: a cover's text", scheme.onSurfaceVariant, veil)
                val bar = readableOn(scheme.primary, ground, GRAPHIC_CONTRAST)
                assertContrast("$side, $name: the bus bar", bar, ground, GRAPHIC_CONTRAST)
            }
        }
    }
}
