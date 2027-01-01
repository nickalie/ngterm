package com.nickalie.ngterm.android.page

import android.app.Application
import android.content.ComponentName
import android.content.ContextWrapper
import android.content.Intent
import android.content.ServiceConnection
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
import java.io.File
import java.io.IOException
import java.util.concurrent.CompletableFuture
import java.util.concurrent.Executor

/** The service that draws a PDF file and its client, over a stand-in for the system's renderer. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(shadows = [PdfServiceTest.Renderer::class, PdfServiceTest.Page::class])
class PdfServiceTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val processes = mutableListOf<String>()
    private var connects = true
    private var cache: File? = null
    private val reader = IsolatedPdfReader(Device())

    // Robolectric knows no isolated process, and this device can have no room or a service that does not start
    private inner class Device : ContextWrapper(app) {
        override fun bindIsolatedService(
            service: Intent,
            flags: Int,
            instanceName: String,
            executor: Executor,
            conn: ServiceConnection,
        ): Boolean {
            processes += instanceName
            return !connects || super.bindService(service, flags, executor, conn)
        }

        override fun unbindService(conn: ServiceConnection) {
            ended += 1
            if (connects) super.unbindService(conn)
        }

        override fun getCacheDir(): File = cache ?: super.getCacheDir()
    }

    private var ended = 0

    private fun serve(binder: IBinder) =
        shadowOf(app).setComponentNameAndServiceForBindService(ComponentName(app, PdfService::class.java), binder)

    // the pages of a file of [sizes], as the service opens it
    private fun sheets(
        service: IBinder,
        sizes: String,
    ): PdfService.Sheets {
        content = sizes
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        ParcelFileDescriptor.createPipe().first().writeToParcel(data, 0)
        data.setDataPosition(0)
        service.transact(PdfService.OPEN, data, reply, 0)
        reply.setDataPosition(0)
        reply.createIntArray()
        return reply.readStrongBinder() as PdfService.Sheets
    }

    private fun PdfService.Sheets.drawn(index: Int): Bitmap {
        val (from, into) = ParcelFileDescriptor.createPipe()
        draw(index, 50, into)
        return BitmapFactory.decodeStream(ParcelFileDescriptor.AutoCloseInputStream(from))
    }

    @Test
    fun aFileGivesTheSizeOfEachPageAndItsPictures() {
        val service = Robolectric.setupService(PdfService::class.java).onBind(null)
        serve(service)
        content = "200x100 100x400"
        val file = reader.make()
        assertEquals(listOf(PdfSize(200, 100), PdfSize(100, 400)), offMain { file.read(byteArrayOf(1)) })
        val drawn = sheets(service, content).drawn(1)
        assertEquals(50, drawn.width)
        assertEquals(200, drawn.height)
        assertEquals("a page has a white ground", Color.WHITE, drawn.getPixel(40, 150))
        assertEquals(Color.RED, drawn.getPixel(0, 0))
        file.close()
        file.close()
        assertEquals(1, ended)
    }

    @Test
    fun twoOpenFilesDrawEachItsOwnPagesInAProcessOfItsOwn() {
        val service = Robolectric.setupService(PdfService::class.java).onBind(null)
        val first = sheets(service, "100x100")
        val second = sheets(service, "100x300")
        assertEquals(listOf(50, 150, 50), listOf(first, second, first).map { it.drawn(0).height })
        serve(service)
        repeat(2) { offMain { reader.make().read(byteArrayOf(1)) } }
        assertEquals(2, processes.toSet().size)
        assertTrue("the system takes no other sign", processes.all { name -> name.all { it.isLetterOrDigit() } })
    }

    @Test
    @Config(sdk = [26])
    fun aFileOpensBeforeAndroidHadAProcessForEach() {
        serve(Robolectric.setupService(PdfService::class.java).onBind(null))
        content = "200x100"
        val file = reader.make()
        assertEquals(listOf(PdfSize(200, 100)), offMain { file.read(byteArrayOf(1)) })
        file.close()
        assertEquals(1, ended)
        assertEquals(emptyList<String>(), processes)
    }

    @Test
    fun aFileThatCannotBeReadHasNoPages() {
        serve(Robolectric.setupService(PdfService::class.java).onBind(null))
        for (unreadable in listOf("no pdf", "locked")) {
            content = unreadable
            assertEquals(unreadable, emptyList<PdfSize>(), offMain { reader.make().read(byteArrayOf(1)) })
        }
        assertEquals(
            "no copy of the file stays",
            emptyList<String>(),
            app.cacheDir
                .list()
                .orEmpty()
                .toList(),
        )
        content = "1x1"
        cache = File(app.cacheDir, "no room")
        assertEquals(emptyList<PdfSize>(), offMain { reader.make().read(byteArrayOf(1)) })
    }

    @Test(timeout = WAIT_MS)
    fun aFileClosesWhileItsProcessStarts() {
        connects = false
        val file = reader.make()
        val read = CompletableFuture.supplyAsync { file.read(byteArrayOf(1)) }
        while (processes.isEmpty()) Thread.sleep(POLL_MS)
        file.close()
        assertEquals(emptyList<PdfSize>(), read.get())
        assertEquals(1, ended)
        val late = reader.make().also { it.close() }
        assertEquals(emptyList<PdfSize>(), late.read(byteArrayOf(1)))
        assertEquals("a closed file starts no process", 1, processes.size)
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
                    reply?.writeIntArray(intArrayOf(200, 100))
                    reply?.writeStrongBinder(this)
                    return true
                }
            },
        )
        val file = reader.make()
        assertNull("not read yet", file.draw(0, 50))
        assertEquals(1, offMain { file.read(byteArrayOf(1)) }.size)
        assertNull("the page did not draw", offMain { file.draw(0, 50) })
        dead = true
        assertNull(offMain { file.draw(0, 50) })
        assertEquals(emptyList<PdfSize>(), offMain { reader.make().read(byteArrayOf(1)) })
        shadowOf(app).declareComponentUnbindable(ComponentName(app, PdfService::class.java))
        assertEquals(emptyList<PdfSize>(), offMain { reader.make().read(byteArrayOf(1)) })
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
        const val WAIT_MS = 20_000L
        var content = ""
    }
}
