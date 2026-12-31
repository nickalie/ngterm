package com.nickalie.ngterm.android.ui.terminal

import com.nickalie.ngterm.core.fake.FakeCursor
import com.nickalie.ngterm.core.fake.FakeImage
import com.nickalie.ngterm.core.fake.FakePlacement
import com.nickalie.ngterm.core.fake.FakeRun
import com.nickalie.ngterm.core.fake.RowBufferWriter
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * The reader against the Rust writer's golden fixture (crates/ngterm-mobile/tests/fixtures/rows-golden.bin, the
 * screen rows/tests.rs's `GOLDEN_BYTES` draws on a 12 × 4 grid), with the values the Rust side's own tests of the
 * fixture check; and the test fixtures' writer, which the views' fakes pack frames with, against the same bytes.
 */
class RowBufferReaderTest {
    private val golden: ByteArray = File(requireNotNull(System.getProperty("ngterm.rowsGolden"))).readBytes()

    /** The same for the images (images-golden.bin, the screen of rows/tests.rs's `IMAGES`). */
    private val images: ByteArray = File(requireNotNull(System.getProperty("ngterm.imagesGolden"))).readBytes()

    private fun summary(run: TerminalRun) =
        listOf(run.column, run.span, run.kind, run.underline, run.attributes, run.foreground ushr 24, run.text)

    @Test
    fun theGoldenFixturesHeader() {
        val frame = RowBufferReader.read(golden)
        val header = frame.header
        assertTrue(header.full)
        assertFalse(header.stale)
        assertEquals(1L, header.seq)
        assertEquals(12 to 4, header.columns to header.rows)
        assertEquals(0xFFFFFFFF.toInt(), header.defaultForeground)
        assertEquals(0xFF282C34.toInt(), header.defaultBackground)
        assertEquals(0, header.cursorColor)
        val cursor = header.cursor
        assertEquals(10 to 3, cursor.column to cursor.row)
        assertEquals(CursorShape.Bar, cursor.shape)
        assertTrue(cursor.inView && cursor.visible && cursor.blinking)
        assertFalse(cursor.password || cursor.wideTail)
        assertEquals(listOf(SelectedSpan(0, 0, 3)), frame.selection)
        assertEquals(listOf(0, 1, 2, 3), frame.rows.map { it.index })
    }

    @Test
    fun theGoldenFixturesRows() {
        val rows = RowBufferReader.read(golden).rows
        val bold = TerminalRun.ATTR_BOLD
        val inverse = TerminalRun.ATTR_INVERSE
        assertEquals(
            listOf(
                listOf(0, 4, 0, 0, bold, 0xFF, "bold"),
                listOf(4, 1, 0, 0, 0, 0, " "),
                listOf(5, 2, 0, TerminalRun.UNDERLINE_SINGLE, 0, 0, "ul"),
            ),
            rows[0].runs.map(::summary),
        )
        assertEquals(0xFFCC6666.toInt(), rows[0].runs[0].foreground)
        assertEquals(0xFF010203.toInt(), rows[0].runs[2].background)
        val wide = TerminalRun.RUN_WIDE
        val cluster = TerminalRun.RUN_CLUSTER
        assertEquals(
            listOf(
                listOf(0, 2, wide, 0, 0, 0, "中"),
                listOf(2, 1, cluster, 0, 0, 0, "é"),
                listOf(3, 1, 0, 0, inverse, 0, "i"),
                listOf(4, 2, wide or cluster, 0, 0, 0, "👍🏽"),
            ),
            rows[1].runs.map(::summary),
        )
        assertTrue(rows[1].runs[0].wide && !rows[1].runs[0].cluster)
        assertTrue(rows[1].runs[3].wide && rows[1].runs[3].cluster)
        assertTrue(rows[2].wrapped)
        assertFalse(rows[3].wrapped)
        assertEquals(listOf(listOf(0, 12, 0, 0, 0, 0, "wrapping pas")), rows[2].runs.map(::summary))
        assertEquals(listOf(listOf(0, 10, 0, 0, 0, 0, "t the edge")), rows[3].runs.map(::summary))
    }

    /** The fakes' writer packs the golden screen byte for byte as the Rust writer does. */
    @Test
    fun theFixturesWriterPacksTheGoldenScreenAsRustDoes() {
        val packed =
            RowBufferWriter(12, 4, cursor = FakeCursor(10, 3, style = 1, blinking = true))
                .row(
                    0,
                    FakeRun(0, "bold", attributes = FakeRun.BOLD, foreground = 0xFFCC6666.toInt()),
                    FakeRun(4, " "),
                    FakeRun(5, "ul", underline = 1, background = 0xFF010203.toInt()),
                ).row(
                    1,
                    FakeRun(0, "中", kind = FakeRun.WIDE),
                    FakeRun(2, "é", kind = FakeRun.CLUSTER),
                    FakeRun(3, "i", attributes = FakeRun.INVERSE),
                    FakeRun(4, "👍🏽", kind = FakeRun.WIDE or FakeRun.CLUSTER),
                ).row(2, FakeRun(0, "wrapping pas"), wrapped = true)
                .text(3, "t the edge")
                .select(0, 0, 3)
                .bytes()
        assertArrayEquals(golden, packed)
    }

    @Test
    fun theGoldenFixtureOfTheImages() {
        val frame = RowBufferReader.read(images)
        assertTrue(frame.header.full)
        val shown = requireNotNull(frame.images)
        assertEquals(PixelPair(8, 16), shown.cell)
        assertEquals(listOf(1, 2, 4, 3), shown.images.map { it.key.id })
        assertEquals(shown.images.toSet(), shown.shown)
        assertEquals(2 to 1, shown.images[0].width to shown.images[0].height)
        val whole = ImageSource(0, 0, 2, 1)
        val none = PixelPair(0, 0)
        val listed = shown.images
        assertEquals(
            listOf(
                ImagePlacement(listed[0], ImageLayer.BelowBackground, 0, 0, none, PixelPair(16, 32), whole),
                ImagePlacement(
                    listed[1],
                    ImageLayer.BelowText,
                    3,
                    1,
                    PixelPair(3, 5),
                    PixelPair(13, 11),
                    ImageSource(1, 0, 1, 1),
                ),
                ImagePlacement(
                    listed[2],
                    ImageLayer.BelowText,
                    0,
                    3,
                    PixelPair(0, 4),
                    PixelPair(8, 8),
                    ImageSource(0, 0, 1, 1),
                ),
                ImagePlacement(listed[3], ImageLayer.AboveText, 0, -1, none, PixelPair(16, 48), whole),
            ),
            shown.placements,
        )
        assertEquals(null, RowBufferReader.read(golden).images)
    }

    /** The fakes' writer packs the golden images byte for byte as the Rust writer does. */
    @Test
    fun theFixturesWriterPacksTheGoldenImagesAsRustDoes() {
        val frame = RowBufferReader.read(images)
        val held =
            requireNotNull(
                frame.images,
            ).images.map { FakeImage(it.key.id, it.key.generation, it.width, it.height) }
        val placements =
            listOf(
                FakePlacement(held[0], 0, 0, 0, 16 to 32),
                FakePlacement(held[1], 1, 3, 1, 13 to 11, 3 to 5, listOf(1, 0, 1, 1)),
                FakePlacement(held[2], 1, 0, 3, 8 to 8, 0 to 4),
                FakePlacement(held[3], 2, 0, -1, 16 to 48),
            )
        val cursor = frame.header.cursor
        val packed =
            RowBufferWriter(12, 4, frame.header.seq, cursor = FakeCursor(cursor.column, cursor.row, blinking = true))
                .also { writer -> for (row in 0..2) writer.row(row) }
                .text(3, "  text")
                .images(8 to 16, held, placements)
                .bytes()
        assertArrayEquals(images, packed)
    }

    @Test
    fun aCutOrWrongImageSectionIsRefused() {
        for (length in images.size - SECTION_TAIL until images.size) {
            assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(images.copyOf(length)) }
        }
        val placement = images.size - PLACEMENT_BYTES
        val stray = images.copyOf().also { it[placement] = 9 }
        assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(stray) }
        val negative = images.copyOf().also { it[images.size - 4 * PLACEMENT_BYTES - 1] = -1 }
        assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(negative) }
        // a length past an Int is past any screen
        val huge = images.copyOf().also { it[images.size - 1] = -1 }
        assertEquals(
            Int.MAX_VALUE,
            RowBufferReader
                .read(huge)
                .images!!
                .placements
                .last()
                .source.height,
        )
    }

    @Test
    fun aFrameKeepsTheImagesItDoesNotBring() {
        val screen = TerminalScreen()
        screen.apply(RowBufferReader.read(images))
        val held = screen.images
        assertEquals(4, held.placements.size)
        screen.apply(RowBufferReader.read(RowBufferWriter(12, 4, seq = 2, full = false).text(0, "text").bytes()))
        assertEquals(held, screen.images)
        screen.apply(RowBufferReader.read(RowBufferWriter(12, 4, seq = 3).bytes()))
        assertEquals("a whole frame with none has none", ScreenImages.None, screen.images)
    }

    @Test
    fun anotherMagicOrVersionOrACutBufferIsRefused() {
        val magic = golden.copyOf().also { it[0] = 'X'.code.toByte() }
        assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(magic) }
        val version = golden.copyOf().also { it[4] = 2 }
        val refused = assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(version) }
        assertEquals("row buffer version 2, not 1", refused.message)
        for (length in listOf(0, 39, 40, golden.size - 1)) {
            assertThrows(MalformedFrameException::class.java) { RowBufferReader.read(golden.copyOf(length)) }
        }
    }

    private companion object {
        const val PLACEMENT_BYTES = 45

        /** The section of the images: cell, counts, four images and four placements. */
        const val SECTION_TAIL = 16 + 4 * 20 + 4 * PLACEMENT_BYTES
    }
}
