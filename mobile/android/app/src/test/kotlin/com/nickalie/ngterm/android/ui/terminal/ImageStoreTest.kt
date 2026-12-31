package com.nickalie.ngterm.android.ui.terminal

import com.nickalie.ngterm.core.fake.FakeImage
import com.nickalie.ngterm.core.fake.FakePane
import com.nickalie.ngterm.core.fake.FakePlacement
import com.nickalie.ngterm.core.ffi.PaneImage
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.GraphicsMode
import kotlin.coroutines.EmptyCoroutineContext

/** Which bitmaps a pane holds: each image asked for once, within the budget, gone when its image is. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ImageStoreTest {
    private val pane = FakePane().also { it.images = { _, _ -> solidImage(SIDE, SIDE, RED) } }

    private fun image(
        id: Int,
        generation: Long = 1,
        side: Int = SIDE,
    ) = FakeImage(id, generation, side, side)

    /** A screen that shows [shown], in a terminal that also holds [others]. */
    private fun screen(
        vararg shown: FakeImage,
        others: List<FakeImage> = emptyList(),
    ) = screenImages(shown.toList() + others, shown.map { FakePlacement(it, 1, 0, 0, 10 to 10) })

    private fun ImageStore.take(now: ScreenImages): Boolean {
        show(now)
        return runBlocking { load(pane, EmptyCoroutineContext) }
    }

    private fun ImageStore.has(
        now: ScreenImages,
        id: Int,
    ) = bitmap(now.images.first { it.key.id == id }) != null

    @Test
    fun anImageIsAskedForOnceAndGoesWithItsKey() {
        val store = ImageStore()
        val both = screen(image(1), image(2))
        assertFalse(store.wants)
        store.show(both)
        assertTrue(store.wants)
        assertTrue(store.take(both))
        assertEquals(listOf(1u to 1uL, 2u to 1uL), pane.imagesAsked)
        val red = store.bitmap(both.images[0])!!
        assertEquals(RED, red.getPixel(0, 0))
        assertFalse(store.wants)
        assertFalse(store.take(both))
        assertEquals(2, pane.imagesAsked.size)

        // scrolled off, but the terminal still holds it
        val one = screen(image(1), others = listOf(image(2)))
        store.show(one)
        assertTrue(store.has(one, 2))
        store.show(screen(image(1)))
        assertFalse(store.has(one, 2))
        assertSame(red, store.bitmap(one.images[0]))

        store.clear()
        assertEquals(0L, store.bytes)
        assertTrue(store.wants)
    }

    @Test
    fun bitmapsReadWhileTheStoreIsClearedGoTooAndLoadAgain() {
        val store = ImageStore()
        val now = screen(image(1))
        pane.images = { _, _ -> solidImage(SIDE, SIDE, RED).also { store.clear() } }
        assertFalse(store.take(now))
        assertEquals(0L, store.bytes)
        assertNull(store.bitmap(now.images[0]))
        assertTrue(store.wants)
        pane.images = { _, _ -> solidImage(SIDE, SIDE, RED) }
        assertTrue(store.take(now))
        assertTrue(store.has(now, 1))
    }

    @Test
    fun theOldPixelsStayUntilTheNewOnesOfTheirSizeCome() {
        val store = ImageStore()
        store.take(screen(image(1)))
        val next = screen(image(1, generation = 2))
        store.show(next)
        assertNotNull("an animation does not blink", store.bitmap(next.images[0]))
        val larger = screen(image(1, generation = 2, side = 2 * SIDE))
        assertNull("another size is another picture", store.bitmap(larger.images[0]))
        pane.images = { _, _ -> solidImage(SIDE, SIDE, BLUE) }
        store.take(next)
        assertEquals(BLUE, store.bitmap(next.images[0])!!.getPixel(0, 0))
        assertEquals("the old pixels are gone", IMAGE_BYTES, store.bytes)
    }

    @Test
    fun anImageThatChangesAllTheTimeLeavesTheOthersTheirTurn() {
        val store = ImageStore(budget = 4L * LARGE * LARGE * 4)
        pane.images = { _, _ -> solidImage(1, 1, RED) }
        // each as large as one load takes
        store.take(screen(image(1, side = LARGE), image(2, side = LARGE)))
        val moved = screen(image(1, generation = 2, side = LARGE), image(2, side = LARGE))
        store.take(moved)
        assertEquals(listOf(1u to 1uL, 2u to 1uL), pane.imagesAsked)
        store.take(moved)
        assertEquals(1u to 2uL, pane.imagesAsked.last())
    }

    @Test
    fun theScreenComesBeforeTheRestOfTheBudget() {
        val store = ImageStore(budget = 2 * IMAGE_BYTES)
        val all = (1..4).map { image(it) }
        store.take(screen(all[0], all[1], others = all.drop(2)))
        val next = screen(all[2], others = all - all[2])
        store.take(next)
        assertEquals(listOf(false, true, true, false), all.map { store.has(next, it.id) })
        assertEquals(2 * IMAGE_BYTES, store.bytes)

        val flood = screen(*all.toTypedArray())
        store.take(flood)
        assertFalse("nothing more fits", store.wants)
        assertEquals(2 * IMAGE_BYTES, store.bytes)
    }

    @Test
    fun aFloodOfSmallImagesHoldsABoundedNumberOfBitmaps() {
        val store = ImageStore()
        val flood = screen(*(1..ImageStore.MAX_BITMAPS + 10).map { image(it, side = 1) }.toTypedArray())
        store.take(flood)
        assertEquals(ImageStore.MAX_BITMAPS, pane.imagesAsked.size)
        assertFalse(store.wants)
    }

    @Test
    fun anImageWithNoOrBrokenPixelsIsNotAskedForAgain() {
        val broken = listOf(null, PaneImage(2u, 2u, ByteArray(15)), PaneImage(0u, 0u, ByteArray(0)))
        for ((index, answer) in broken.withIndex()) {
            pane.images = { _, _ -> answer }
            val store = ImageStore()
            val now = screen(image(index + 1))
            assertFalse(store.take(now))
            assertFalse(store.wants)
            assertNull(store.bitmap(now.images[0]))
        }
        pane.images = { _, _ -> throw OutOfMemoryError() }
        val store = ImageStore()
        assertFalse("the app goes on", store.take(screen(image(9))))
    }

    private companion object {
        const val SIDE = 2
        const val LARGE = 2048
        const val IMAGE_BYTES = 16L
        const val RED = 0xFFFF0000.toInt()
        const val BLUE = 0xFF0000FF.toInt()
    }
}
