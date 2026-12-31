package com.nickalie.ngterm.android.ui.terminal

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Typeface
import androidx.compose.ui.geometry.Size
import com.nickalie.ngterm.core.fake.FakeCursor
import com.nickalie.ngterm.core.fake.FakeImage
import com.nickalie.ngterm.core.fake.FakePlacement
import com.nickalie.ngterm.core.fake.FakeRun
import com.nickalie.ngterm.core.fake.RowBufferWriter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode

/** The painter against the glyph cache it shares the font's paints with, and where it puts the images. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class TerminalPainterTest {
    // a bold face wider than the monospace cell, so its glyphs are squeezed into their cells
    private fun font() =
        TerminalFont(
            TerminalTypefaces(
                regular = Typeface.MONOSPACE,
                bold = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD),
                italic = Typeface.MONOSPACE,
                boldItalic = Typeface.MONOSPACE,
            ),
            size = 32f,
        )

    private fun xs(layout: RowLayout) = layout.draws.map { it.x to it.scaleX }

    /** Draws [writer]'s frame with each image in one color of [colors], at any size of the view's cell. */
    private fun drawn(
        writer: RowBufferWriter,
        colors: Map<Int, Int>,
    ): (Float, Float) -> Int {
        val font = font()
        val screen = TerminalScreen().also { it.apply(RowBufferReader.read(writer.bytes())) }
        val picture = Bitmap.createBitmap(400, 200, Bitmap.Config.ARGB_8888)
        val bitmaps = { image: TerminalImage ->
            colors[image.key.id]?.let { ImageStore.bitmapOf(solidImage(image.width, image.height, it)) }
        }
        val look = TerminalLook(selectionColor = 0, focused = true)
        TerminalPainter(font, GlyphCache(font)).draw(Canvas(picture), screen, Size(400f, 200f), look, bitmaps)
        return { column, row -> picture.getPixel((column * font.cellWidth).toInt(), (row * font.cellHeight).toInt()) }
    }

    private fun writer() = RowBufferWriter(10, 4, cursor = null)

    @Test
    fun theLayersOfTheImagesGoUnderAndOverTheBackgroundsAndTheText() {
        val held = (1..3).map { FakeImage(it, 1, 1, 1) }
        val placements = held.mapIndexed { index, image -> FakePlacement(image, index, index * 3, 0, 20 to 40) }
        val ground = FakeRun(0, "█ ", foreground = TEXT, background = RowBufferWriter.GHOSTTY_BACKGROUND)
        val runs = Array(3) { ground.copy(column = it * 3) }
        val at =
            drawn(writer().row(0, *runs).images(10 to 20, held, placements), mapOf(1 to RED, 2 to GREEN, 3 to BLUE))
        // a full block, a cell with a ground of its own in the default color, and the row below with neither
        assertEquals(
            listOf(TEXT, RowBufferWriter.GHOSTTY_BACKGROUND, RED),
            listOf(at(.5f, .5f), at(1.5f, .5f), at(.5f, 1.5f)),
        )
        assertEquals(listOf(TEXT, GREEN, GREEN), listOf(at(3.5f, .5f), at(4.5f, .5f), at(3.5f, 1.5f)))
        assertEquals(listOf(BLUE, BLUE, BLUE), listOf(at(6.5f, .5f), at(7.5f, .5f), at(6.5f, 1.5f)))
    }

    @Test
    fun anImageIsScaledFromTheCoresCellToTheViewsAndMovedByItsOffset() {
        val image = FakeImage(1, 1, 1, 1)
        // one cell and a half from its left, two rows and a half from a row over the top
        val placement = FakePlacement(image, 1, 1, -1, size = 10 to 40, offset = 5 to 10)
        val at = drawn(writer().images(10 to 20, listOf(image), listOf(placement)), mapOf(1 to RED))
        val ground = RowBufferWriter.GHOSTTY_BACKGROUND
        assertEquals(listOf(ground, RED, RED, ground), listOf(1.4f, 1.6f, 2.4f, 2.6f).map { at(it, .5f) })
        assertEquals(listOf(RED, RED, ground), listOf(.1f, 1.4f, 1.6f).map { at(2f, it) })
    }

    @Test
    fun anImageIsCutAtTheEdgesOfTheGrid() {
        val image = FakeImage(1, 1, 1, 1)
        val placement = FakePlacement(image, 1, 2, 1, size = 90 to 90)
        val at =
            drawn(
                RowBufferWriter(3, 2, cursor = null).images(10 to 20, listOf(image), listOf(placement)),
                mapOf(1 to RED),
            )
        val ground = RowBufferWriter.GHOSTTY_BACKGROUND
        assertEquals(listOf(RED, ground, ground), listOf(at(2.5f, 1.5f), at(3.5f, 1.5f), at(2.5f, 2.5f)))
    }

    @Test
    fun onlyThePartAskedForIsDrawnAlsoOfAPictureThatCameSmaller() {
        // 8 x 4, its right half blue, handed out at half the size
        val image = FakeImage(1, 1, 8, 4)
        val small = ImageStore.bitmapOf(fakeImage(4, 2) { x, _ -> if (x < 2) RED else BLUE })
        val font = font()
        val drawn = { source: List<Int> ->
            val placement = FakePlacement(image, 2, 0, 0, 40 to 40, source = source)
            val screen = TerminalScreen()
            val frame = writer().images(10 to 20, listOf(image), listOf(placement)).bytes()
            screen.apply(RowBufferReader.read(frame))
            val picture = Bitmap.createBitmap(400, 200, Bitmap.Config.ARGB_8888)
            ImagePainter(font).draw(Canvas(picture), screen, ImageLayer.AboveText) { small }
            listOf(1.5f, 2.5f).map { picture.getPixel((it * font.cellWidth).toInt(), font.cellHeight) }
        }
        assertEquals(listOf(RED, BLUE), drawn(listOf(0, 0, 8, 4)))
        assertEquals(listOf(RED, RED), drawn(listOf(0, 0, 4, 4)))
        assertEquals(listOf(BLUE, BLUE), drawn(listOf(4, 0, 4, 4)))
    }

    @Test
    fun aSqueezedGlyphLeavesTheSharedPaintAtItsOwnWidthForTheRowsLaidOutAfter() {
        val bold = FakeRun.BOLD
        val screen = TerminalScreen()
        screen.apply(
            RowBufferReader.read(
                RowBufferWriter(10, 2, cursor = FakeCursor(0, 1, visible = false))
                    .row(0, FakeRun(0, "WWW", attributes = bold))
                    .row(1, FakeRun(0, "il", attributes = bold))
                    .bytes(),
            ),
        )
        val font = font()
        val glyphs = GlyphCache(font)
        val painter = TerminalPainter(font, glyphs)
        val canvas = Canvas(Bitmap.createBitmap(400, 200, Bitmap.Config.ARGB_8888))
        painter.draw(canvas, screen, Size(400f, 200f), TerminalLook(selectionColor = 0, focused = true))

        assertTrue("the wide row is squeezed", glyphs.layout(screen.row(0)!!).draws.any { it.scaleX < 1f })
        assertEquals(1f, font.paint(TerminalRun.ATTR_BOLD).textScaleX)
        // the row laid out after the squeezed one is measured as on a fresh font
        assertEquals(xs(GlyphCache(font()).layout(screen.row(1)!!)), xs(glyphs.layout(screen.row(1)!!)))
    }

    private companion object {
        const val TEXT = 0xFFFFFFFF.toInt()
        const val RED = 0xFFFF0000.toInt()
        const val GREEN = 0xFF00FF00.toInt()
        const val BLUE = 0xFF0000FF.toInt()
    }
}
