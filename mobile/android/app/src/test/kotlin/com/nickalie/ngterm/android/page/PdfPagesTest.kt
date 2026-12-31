package com.nickalie.ngterm.android.page

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** The PDF file of a page as its web view opens it and its screen closes it, each on a thread of its own. */
@RunWith(AndroidJUnit4::class)
class PdfPagesTest {
    private val made = mutableListOf<File>()
    private val pages =
        PdfPages({ File().also { made += it } }, PageWords(ApplicationProvider.getApplicationContext<Context>()))

    // a file of the pages that [bytes] count; [SLOW] gives its page only as it is closed, and [BROKEN] has none
    private class File : PdfFile {
        val reads = CountDownLatch(1)
        val closed = CountDownLatch(1)

        override fun read(bytes: ByteArray): List<PdfSize> {
            reads.countDown()
            if (bytes.contentEquals(SLOW)) closed.await()
            return if (bytes.contentEquals(BROKEN)) emptyList() else List(bytes.size) { PdfSize(1, 1) }
        }

        override fun draw(
            index: Int,
            width: Int,
        ) = byteArrayOf(index.toByte())

        override fun close() = closed.countDown()
    }

    private val File.isClosed get() = closed.count == 0L

    private fun picture(
        html: String?,
        index: Int,
    ) = checkNotNull(Regex("""src="([^"]+/$index)"""").find(checkNotNull(html))).groupValues[1]

    @Test(timeout = WAIT_MS)
    fun aPageClosesWhileItsFileOpens() {
        val opened = CompletableFuture.supplyAsync { pages.open(SLOW, "o") }
        while (made.isEmpty()) Thread.sleep(1)
        assertTrue(made.single().reads.await(WAIT_MS, TimeUnit.MILLISECONDS))
        pages.close()
        assertNull(opened.get())
        assertTrue(made.single().isClosed)
    }

    @Test
    fun aClosedPageOpensNoFile() {
        pages.close()
        assertNull(pages.open(byteArrayOf(1), "o"))
        assertEquals(0, made.size)
    }

    @Test
    fun theNextFileTakesThePlaceOfTheOneBefore() {
        val first = pages.open(byteArrayOf(1, 1), "o")
        assertNotNull(pages.image(picture(first, 1)))
        val second = pages.open(byteArrayOf(1), "o")
        assertEquals(listOf(true, false), made.map { it.isClosed })
        assertNull("a picture of the file before", pages.image(picture(first, 0)))
        assertNotNull(pages.image(picture(second, 0)))
        assertNull("no such page", pages.image(picture(second, 0).dropLast(1) + "1"))
        pages.close()
        assertTrue(made.all { it.isClosed })
        assertNull(pages.image(picture(second, 0)))
    }

    @Test
    fun aFileThatCannotBeReadLeavesTheOneBefore() {
        val first = pages.open(byteArrayOf(1, 1), "o")
        assertNull(pages.open(BROKEN, "o"))
        assertEquals(listOf(false, true), made.map { it.isClosed })
        assertNotNull("the document before still shows", pages.image(picture(first, 1)))
        val third = pages.open(byteArrayOf(1), "o")
        assertEquals(listOf(true, true, false), made.map { it.isClosed })
        assertNull(pages.image(picture(first, 0)))
        assertNotNull(pages.image(picture(third, 0)))
    }

    @Test(timeout = WAIT_MS)
    fun aFileThatIsStillReadGivesWayToTheNextAndThePageBeforeKeepsItsPictures() {
        val first = pages.open(byteArrayOf(1), "o")
        val slow = CompletableFuture.supplyAsync { pages.open(SLOW, "o") }
        while (made.size < 2) Thread.sleep(1)
        assertTrue(made[1].reads.await(WAIT_MS, TimeUnit.MILLISECONDS))
        assertNotNull(pages.image(picture(first, 0)))
        val next = pages.open(byteArrayOf(1), "o")
        assertNull(slow.get())
        assertNotNull(pages.image(picture(next, 0)))
        assertEquals(listOf(true, true, false), made.map { it.isClosed })
    }

    private companion object {
        val BROKEN = byteArrayOf(0)
        val SLOW = byteArrayOf(2)
        const val WAIT_MS = 20_000L
    }
}
