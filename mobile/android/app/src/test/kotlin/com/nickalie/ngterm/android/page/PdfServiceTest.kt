package com.nickalie.ngterm.android.page

import android.app.Application
import android.content.ComponentName
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Rect
import android.graphics.pdf.PdfRenderer
import android.os.Binder
import android.os.DeadObjectException
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import android.os.ParcelFileDescriptor
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadow.api.Shadow
import java.io.IOException
import java.util.concurrent.CompletableFuture

/** The service that draws a PDF file and its client, over a stand-in for the system's renderer. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(shadows = [PdfServiceTest.Renderer::class, PdfServiceTest.Page::class])
class PdfServiceTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val reader = IsolatedPdfReader(app)

    private fun serve(binder: IBinder) =
        shadowOf(app).setComponentNameAndServiceForBindService(ComponentName(app, PdfService::class.java), binder)

    @Test
    fun aFileGivesTheSizeOfEachPageAndItsPictures() {
        content = "200x100 100x400"
        val service = Robolectric.setupService(PdfService::class.java)
        serve(service.onBind(null))
        val file = checkNotNull(offMain { reader.open(byteArrayOf(1)) })
        assertEquals(listOf(PdfSize(200, 100), PdfSize(100, 400)), file.pages)
        val (from, into) = ParcelFileDescriptor.createPipe()
        assertTrue(service.draw(1, 50, into))
        val drawn = BitmapFactory.decodeStream(ParcelFileDescriptor.AutoCloseInputStream(from))
        assertEquals(50, drawn.width)
        assertEquals(200, drawn.height)
        assertEquals("a page has a white ground", Color.WHITE, drawn.getPixel(40, 150))
        assertEquals(Color.RED, drawn.getPixel(0, 0))
        file.close()
        assertEquals(1, shadowOf(app).unboundServiceConnections.size)
    }

    @Test
    fun aFileThatCannotBeReadGivesNoneAndLetsItsProcessGo() {
        serve(Robolectric.setupService(PdfService::class.java).onBind(null))
        for (unreadable in listOf("no pdf", "locked")) {
            content = unreadable
            assertNull(unreadable, offMain { reader.open(byteArrayOf(1)) })
        }
        assertEquals(2, shadowOf(app).unboundServiceConnections.size)
        assertEquals(
            "no copy of the file stays",
            emptyList<String>(),
            app.cacheDir
                .list()
                .orEmpty()
                .toList(),
        )
    }

    @Test
    fun aProcessThatEndsGivesNoPictureAndOneThatDoesNotStartNoFile() {
        var dead = false
        serve(
            object : Binder() {
                override fun onTransact(
                    code: Int,
                    data: Parcel,
                    reply: Parcel?,
                    flags: Int,
                ): Boolean {
                    if (dead) throw DeadObjectException()
                    if (code == PdfService.OPEN) reply?.writeIntArray(intArrayOf(200, 100)) else reply?.writeInt(0)
                    return true
                }
            },
        )
        val file = checkNotNull(offMain { reader.open(byteArrayOf(1)) })
        assertNull("the page did not draw", offMain { file.draw(0, 50) })
        dead = true
        assertNull(offMain { file.draw(0, 50) })
        assertNull(offMain { reader.open(byteArrayOf(1)) })
        shadowOf(app).declareComponentUnbindable(ComponentName(app, PdfService::class.java))
        assertNull(offMain { reader.open(byteArrayOf(1)) })
    }

    // the reader waits for the main thread, so it runs on another one
    private fun <T> offMain(run: () -> T): T {
        val result = CompletableFuture.supplyAsync(run)
        while (!result.isDone) {
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(POLL_MS)
        }
        return result.get()
    }

    /** Takes [content], "WxH WxH", for a file with those pages: a test cannot read what goes through a parcel. */
    @Implements(PdfRenderer::class)
    class Renderer {
        private var sizes = emptyList<PdfSize>()

        @Implementation
        @Suppress("ktlint:standard:function-naming", "FunctionNaming", "UNUSED_PARAMETER")
        fun __constructor__(file: ParcelFileDescriptor) {
            if (content == "locked") throw SecurityException("password")
            if ("x" !in content) throw IOException("not a file of this kind")
            sizes = content.split(" ").map { it.split("x").map(String::toInt) }.map { (w, h) -> PdfSize(w, h) }
        }

        @Implementation
        fun getPageCount() = sizes.size

        @Implementation
        fun openPage(index: Int): PdfRenderer.Page =
            Shadow.newInstanceOf(PdfRenderer.Page::class.java).also {
                Shadow.extract<Page>(it).size = sizes[index]
            }

        @Implementation
        fun close() = Unit
    }

    /** Draws a red dot in the page's corner. */
    @Implements(PdfRenderer.Page::class)
    class Page {
        internal var size = PdfSize(0, 0)

        @Implementation
        fun getWidth() = size.width

        @Implementation
        fun getHeight() = size.height

        @Implementation
        @Suppress("UNUSED_PARAMETER")
        fun render(
            into: Bitmap,
            clip: Rect?,
            transform: Matrix?,
            mode: Int,
        ) = into.setPixel(0, 0, Color.RED)

        @Implementation
        fun close() = Unit
    }

    private companion object {
        const val POLL_MS = 5L
        var content = ""
    }
}
