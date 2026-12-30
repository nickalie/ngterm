package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.WindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.LightHostLook
import com.nickalie.ngterm.android.ui.theme.CopperTerminal
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.hostPalette
import com.nickalie.ngterm.core.fake.FakeCursor
import com.nickalie.ngterm.core.fake.FakePane
import com.nickalie.ngterm.core.fake.RowBufferWriter
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode
import kotlin.coroutines.EmptyCoroutineContext

private const val TERMINAL = "terminal"
private const val HALF_BLINK_MS = 600L
private val CURSOR = Color(0xFF00FF00)

/** The system's animation scale, as Remove animations sets it to nothing. */
private class AnimationScale : MotionDurationScale {
    override var scaleFactor by mutableFloatStateOf(1f)
}

private class FocusOf(
    focused: () -> Boolean,
) : WindowInfo {
    private val now = focused
    override val isWindowFocused: Boolean get() = now()
}

/** The cursor of a machine's look blinks as Ghostty's does, only where typing goes, and not without animations. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class TerminalCursorBlinkTest {
    private val scale = AnimationScale()

    @get:Rule
    val compose = createComposeRule(scale)

    private var takesInput by mutableStateOf(true)
    private var windowFocused by mutableStateOf(true)
    private var blinking by mutableStateOf(true)
    private val pane = FakePane()

    private fun show(palette: TerminalPalette = hostPalette(LightHostLook)) {
        var seq = 0L
        pane.frames = { _ ->
            seq++
            RowBufferWriter(COLUMNS, 1, seq = seq, cursor = FakeCursor(0, 0, blinking = blinking))
                .colors(0xFFFFFFFF.toInt(), 0xFF000000.toInt(), 0xFF00FF00.toInt())
                .bytes()
        }
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val state = remember { TerminalState(pane, EmptyCoroutineContext) }
            DisposableEffect(pane) {
                pane.onWake = state::dirty
                onDispose { pane.onWake = null }
            }
            CompositionLocalProvider(LocalWindowInfo provides remember { FocusOf { windowFocused } }) {
                Box(Modifier.size(80.dp, 20.dp).testTag(TERMINAL)) {
                    TerminalView(state, Modifier.size(80.dp, 20.dp), palette = palette, takesInput = takesInput)
                }
            }
        }
        settle()
    }

    // a few frames, well under half a blink, with what the test set seen from the first of them
    private fun settle() {
        Snapshot.sendApplyNotifications()
        repeat(4) { compose.mainClock.advanceTimeByFrame() }
    }

    private fun drawn(): Boolean {
        val pixels = compose.onNodeWithTag(TERMINAL).captureToImage().toPixelMap()
        return pixels[1, pixels.height / 4] == CURSOR
    }

    // whether the cursor is drawn now, and after each of the next halves of a blink
    private fun phases(): List<Boolean> =
        listOf(drawn()) +
            List(2) {
                compose.mainClock.advanceTimeBy(HALF_BLINK_MS)
                drawn()
            }

    private val blinks = listOf(true, false, true)
    private val steady = listOf(true, true, true)

    @Test
    fun aMachinesCursorGoesAndComesWhereTypingGoes() {
        show()
        assertEquals(blinks, phases())
        takesInput = false
        settle()
        assertEquals("typing goes elsewhere", steady, phases())
        takesInput = true
        windowFocused = false
        settle()
        assertEquals("another window has the input", steady, phases())
        windowFocused = true
        settle()
        assertEquals(blinks, phases())
    }

    @Test
    fun aNewFrameShowsTheCursorAgainAndAProgramStopsTheBlink() {
        show()
        compose.mainClock.advanceTimeBy(HALF_BLINK_MS)
        assertEquals(false, drawn())
        pane.onWake?.invoke()
        settle()
        assertEquals(true, drawn())
        blinking = false
        pane.onWake?.invoke()
        settle()
        assertEquals(steady, phases())
    }

    @Test
    fun removedAnimationsKeepTheCursorOn() {
        scale.scaleFactor = 0f
        show()
        assertEquals(steady, phases())
        scale.scaleFactor = 1f
        settle()
        assertEquals(blinks, phases())
    }

    @Test
    fun theAppsOwnCursorNeverBlinks() {
        show(CopperTerminal)
        assertEquals(steady, phases())
    }

    private companion object {
        const val COLUMNS = 8
    }
}
