package com.nickalie.ngterm.android.ui.components

import android.animation.ValueAnimator
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.theme.StatusShape
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode

private const val GLYPH = "glyph"
private const val HALF_BLINK_MS = 500L

/** The mark of a status that the machine wants to blink: it fades and comes back, in a half second each. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class StatusGlyphBlinkTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(blinks: Boolean) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            NgtermTheme {
                Box(Modifier.background(Color.White).testTag(GLYPH)) {
                    StatusGlyph(StatusShape.Circle, Color.Black, size = 24.dp, blinks = blinks)
                }
            }
        }
        compose.mainClock.advanceTimeByFrame()
    }

    // how dark the mark's middle is, from 0 to 1
    private fun ink(): Float {
        val pixels = compose.onNodeWithTag(GLYPH).captureToImage().toPixelMap()
        return 1f - pixels[pixels.width / 2, pixels.height / 2].red
    }

    @Test
    fun aBlinkingMarkFadesAndComesBack() {
        assertTrue(ValueAnimator.areAnimatorsEnabled())
        show(blinks = true)
        assertTrue("bright first: ${ink()}", ink() > 0.9f)
        compose.mainClock.advanceTimeBy(HALF_BLINK_MS)
        assertTrue("faint after half a blink: ${ink()}", ink() < 0.35f)
        compose.mainClock.advanceTimeBy(HALF_BLINK_MS)
        assertTrue("bright again: ${ink()}", ink() > 0.9f)
    }

    @Test
    fun aSteadyMarkStays() {
        show(blinks = false)
        val before = ink()
        compose.mainClock.advanceTimeBy(HALF_BLINK_MS)
        assertEquals(before, ink(), 0f)
    }
}
