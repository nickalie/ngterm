package com.nickalie.ngterm.android.ui.terminal

import android.content.ComponentCallbacks2
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.DarkHostLook
import com.nickalie.ngterm.android.LightHostLook
import com.nickalie.ngterm.android.ui.theme.CopperTerminal
import com.nickalie.ngterm.android.ui.theme.DraftingTerminal
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.hostPalette
import com.nickalie.ngterm.core.fake.FakeCursor
import com.nickalie.ngterm.core.fake.FakeImage
import com.nickalie.ngterm.core.fake.FakePane
import com.nickalie.ngterm.core.fake.FakePlacement
import com.nickalie.ngterm.core.fake.RowBufferWriter
import com.nickalie.ngterm.core.ffi.PaneColorScheme
import com.nickalie.ngterm.core.ffi.PaneInputException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import kotlin.coroutines.EmptyCoroutineContext

/**
 * The view against a fake pane: the grid it gives as its size changes (a phone turned on its side), the frames it
 * asks for (whole after an attach, the changes since the frame it holds otherwise), and the look its pane is given.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "w411dp-h891dp-xhdpi")
class TerminalViewTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var state: TerminalState
    private var size by mutableStateOf(PORTRAIT)
    private var palette by mutableStateOf(CopperTerminal)
    private var shown by mutableStateOf(true)

    private fun show(pane: FakePane) {
        compose.setContent {
            val state = remember(pane) { TerminalState(pane, EmptyCoroutineContext) }
            this.state = state
            DisposableEffect(pane) {
                pane.onWake = state::dirty
                onDispose { pane.onWake = null }
            }
            Box(Modifier.fillMaxSize()) {
                if (shown) TerminalView(state, Modifier.requiredSize(size), palette = palette)
            }
        }
        compose.waitForIdle()
    }

    /** A pane whose frames fill the grid last given with each row's number, at seq 1 and up; closed with none. */
    private fun numberedPane(): FakePane {
        val pane = FakePane()
        var seq = 0L
        pane.frames = { _ ->
            // as the real pane shown with no grid: no terminal until the view gives one
            val grid = pane.sizes.lastOrNull() ?: throw PaneInputException.Closed()
            seq++
            val writer = RowBufferWriter(grid.cols.toInt(), grid.rows.toInt(), seq = seq)
            for (row in 0 until grid.rows.toInt()) writer.text(row, "row $row of ${grid.rows}")
            writer.bytes()
        }
        return pane
    }

    @Test
    fun turningThePhoneGivesThePaneTheGridThatFitsAndDrawsIt() {
        val pane = numberedPane()
        show(pane)
        val portrait = pane.sizes.single()
        assertEquals("the view's grid is the one it gave", portrait, state.grid)
        // whole cells of the font: 411dp at xhdpi is 822 pixels
        assertEquals(822 / portrait.cellWidth.toInt(), portrait.cols.toInt())
        assertEquals(1782 / portrait.cellHeight.toInt(), portrait.rows.toInt())
        assertEquals("row 0 of ${portrait.rows}", state.screen.text(0))

        size = DpSize(PORTRAIT.height, PORTRAIT.width)
        compose.waitForIdle()
        val landscape = pane.sizes.last()
        assertEquals("one resize per turn", 2, pane.sizes.size)
        assertTrue("more columns: $portrait -> $landscape", landscape.cols > portrait.cols)
        assertTrue("fewer rows: $portrait -> $landscape", landscape.rows < portrait.rows)
        assertEquals(portrait.cellWidth to portrait.cellHeight, landscape.cellWidth to landscape.cellHeight)
        assertEquals(landscape.rows.toInt(), state.screen.rowCount)
        assertEquals("row 0 of ${landscape.rows}", state.screen.text(0))

        size = PORTRAIT
        compose.waitForIdle()
        assertEquals("back upright, the first grid again", portrait, pane.sizes.last())
        assertEquals(portrait.rows.toInt(), state.screen.rowCount)
    }

    @Test
    fun aTooSmallViewGivesNoGrid() {
        val pane = numberedPane()
        size = DpSize(4.dp, 4.dp)
        show(pane)
        assertEquals(emptyList<Any>(), pane.sizes)
        assertEquals(null, state.grid)
    }

    @Test
    fun framesAreAskedSinceTheOneHeldAndWholeAfterAnAttach() {
        val pane = FakePane()
        var seq = 4L
        pane.frames = { since ->
            seq++
            RowBufferWriter(10, 2, seq = seq, full = since == 0uL).text(0, "frame $seq").bytes()
        }
        show(pane)
        val first = pane.asked.first()
        assertEquals("the first read is whole", 0uL, first)
        val held = state.screen.seq

        pane.asked.clear()
        state.dirty()
        compose.waitForIdle()
        assertEquals("a dirty pane is read since the frame held", listOf(held.toULong()), pane.asked)

        pane.asked.clear()
        state.attached()
        compose.waitForIdle()
        assertEquals("a fresh terminal is read whole", listOf(0uL), pane.asked)
        assertEquals("frame $seq", state.screen.text(0))
    }

    @Test
    fun aPaneWithNoTerminalKeepsTheLastScreen() {
        val pane = numberedPane()
        show(pane)
        val frames = pane.frames
        pane.frames = null
        state.dirty()
        compose.waitForIdle()
        assertEquals("row 0 of ${pane.sizes.last().rows}", state.screen.text(0))
        compose.onNodeWithContentDescription("Terminal").assertExists()

        pane.frames = frames
        state.attached()
        compose.waitForIdle()
        assertEquals(0uL, pane.asked.last())
    }

    @Test
    fun aStaleFrameIsAskedForAgain() {
        val pane = FakePane()
        var stale = true
        pane.frames = { _ ->
            val writer =
                RowBufferWriter(
                    10,
                    2,
                    seq = if (stale) 1 else 2,
                    stale = stale,
                ).text(0, if (stale) "old" else "new")
            stale = false
            writer.bytes()
        }
        show(pane)
        compose.waitUntil(STALE_WAIT_MS) { state.screen.text(0) == "new" }
    }

    /** A pane whose [image] fills the first four columns and rows, red in its first generation and then blue. */
    private class ImagePane {
        val pane = FakePane()
        var image: FakeImage? = FakeImage(1, 1, 1, 1)
        private var seq = 0L

        init {
            pane.images = { _, generation -> solidImage(1, 1, if (generation == 1uL) RED else BLUE) }
            pane.frames = { since ->
                val writer = RowBufferWriter(10, 4, seq = ++seq, full = since == 0uL, cursor = null)
                val held = listOfNotNull(image)
                writer.images(10 to 20, held, held.map { FakePlacement(it, 1, 0, 0, 40 to 80) }).bytes()
            }
        }
    }

    private fun corner(): Int {
        val picture = compose.onNodeWithContentDescription("Terminal").captureToImage().asAndroidBitmap()
        return picture.getPixel(2, 2)
    }

    private fun refresh() {
        state.dirty()
        compose.waitForIdle()
    }

    @Test
    fun anImageIsDrawnOnceItsPixelsAreHereAndSaidToTalkBack() {
        val images = ImagePane()
        show(images.pane)
        assertEquals(RED, corner())
        assertEquals(listOf(1u to 1uL), images.pane.imagesAsked)
        val terminal = compose.onNodeWithContentDescription("Terminal")
        terminal.assert(hasStateDescription("1 image on the screen"))
        refresh()
        assertEquals("asked for once", 1, images.pane.imagesAsked.size)

        images.image = FakeImage(1, 2, 1, 1)
        refresh()
        assertEquals(BLUE, corner())
        images.image = null
        refresh()
        assertTrue(corner() != BLUE)
        assertEquals(0L, state.images.bytes)
        terminal.assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.StateDescription))
    }

    @Test
    fun aFreshTerminalShowsNoPixelsOfTheOneBefore() {
        val images = ImagePane()
        show(images.pane)
        assertEquals(RED, corner())
        // the same id and size, and its pixels do not come
        images.pane.images = { _, _ -> null }
        images.image = FakeImage(1, 2, 1, 1)
        state.attached()
        compose.waitForIdle()
        assertEquals(2, images.pane.imagesAsked.size)
        assertTrue(corner() != RED)
        assertEquals(0L, state.images.bytes)
    }

    @Test
    fun aHiddenPaneHoldsNoPixelsAndLoadsThemAgainWhenItShows() {
        val images = ImagePane()
        show(images.pane)
        assertTrue(state.images.bytes > 0)
        shown = false
        compose.waitForIdle()
        assertEquals(0L, state.images.bytes)
        shown = true
        compose.waitForIdle()
        assertEquals(RED, corner())
        assertEquals(2, images.pane.imagesAsked.size)
    }

    @Test
    fun androidGetsTheMemoryOfTheImagesBackWhileTheAppIsNotInView() {
        val images = ImagePane()
        show(images.pane)
        val app = RuntimeEnvironment.getApplication()
        compose.runOnUiThread { app.onTrimMemory(ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN - 1) }
        compose.waitForIdle()
        assertEquals("in view they stay", 1, images.pane.imagesAsked.size)
        compose.runOnUiThread {
            app.onTrimMemory(ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN)
            assertEquals(0L, state.images.bytes)
        }
        compose.waitForIdle()
        assertEquals("the next frame has them", RED, corner())
    }

    private fun look(
        now: TerminalPalette,
        dark: Boolean,
    ) {
        palette = now
        compose.runOnIdle { state.look(now, dark) }
        compose.waitForIdle()
    }

    @Test
    fun aLookGivesThePaneThePaletteAsItsColors() {
        val pane = numberedPane()
        show(pane)
        look(DraftingTerminal, dark = false)
        val colors = pane.colors.single()
        assertEquals(DraftingTerminal.toPaneColors(), colors)
        assertEquals(TerminalPalette.ANSI_COLORS, colors.palette.size)
        assertEquals(0xFFF6F8F8u, colors.background)
        assertEquals(0xFF984A19u, colors.cursor)
    }

    @Test
    fun aMachinesLookGivesThePaneItsColorsItsCursorAndItsSideInPlace() {
        val pane = numberedPane()
        show(pane)
        look(CopperTerminal, dark = true)
        assertEquals("the app's own cursor is Ghostty's block", null to null, pane.cursors.last())
        val attaches = pane.asked.count { it == 0uL }

        look(hostPalette(LightHostLook), dark = false)
        assertEquals(LightHostLook.background, pane.colors.last().background)
        assertEquals("bar" to null, pane.cursors.last())
        assertEquals(PaneColorScheme.LIGHT, pane.colorSchemes.last())

        look(hostPalette(DarkHostLook), dark = true)
        assertEquals(DarkHostLook.background, pane.colors.last().background)
        assertEquals("underline" to false, pane.cursors.last())
        assertEquals(PaneColorScheme.DARK, pane.colorSchemes.last())
        assertEquals("the same screen, not a fresh one", attaches, pane.asked.count { it == 0uL })
        assertEquals("row 0 of ${pane.sizes.last().rows}", state.screen.text(0))

        look(CopperTerminal, dark = true)
        assertEquals(CopperTerminal.toPaneColors(), pane.colors.last())
        assertEquals(null to null, pane.cursors.last())
    }

    @Test
    fun theColorsAProgramSetAreDrawnOverTheMachines() {
        // OSC 11 and 12 over the look, and then their reset: the frame says what the terminal holds now
        val look = LightHostLook
        val given = requireNotNull(look.background).toInt() to requireNotNull(look.cursor).toInt()
        var held = PROGRAM_GROUND to PROGRAM_CURSOR
        val pane = FakePane()
        var seq = 0L
        pane.frames = { _ ->
            seq++
            RowBufferWriter(10, 2, seq = seq, cursor = FakeCursor(0, 0))
                .colors(foreground = PROGRAM_TEXT, background = held.first, cursor = held.second)
                .bytes()
        }
        palette = hostPalette(look)
        show(pane)
        val drawn = {
            val picture = compose.onNodeWithContentDescription("Terminal").captureToImage().asAndroidBitmap()
            picture.getPixel(picture.width - 2, picture.height - 2) to picture.getPixel(2, 2)
        }
        assertEquals(held, drawn())
        held = given
        state.dirty()
        compose.waitForIdle()
        assertEquals(given, drawn())
    }

    private companion object {
        const val RED = 0xFFFF0000.toInt()
        const val BLUE = 0xFF0000FF.toInt()
        const val PROGRAM_TEXT = 0xFFEEEEEE.toInt()
        const val PROGRAM_GROUND = 0xFF102030.toInt()
        const val PROGRAM_CURSOR = 0xFFFF00FF.toInt()
        val PORTRAIT = DpSize(411.dp, 891.dp)
        const val STALE_WAIT_MS = 2_000L
    }
}
