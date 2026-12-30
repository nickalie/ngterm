package com.nickalie.ngterm.android.page

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.os.Binder
import android.os.DeadObjectException
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.RemoteException
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/**
 * Draws one PDF file with the system's [PdfRenderer], in an isolated process (the manifest): a machine's file is not
 * trusted, and the process that reads it has no file, no network and none of the app's keys.
 */
class PdfService : Service() {
    private var renderer: PdfRenderer? = null

    private val binder =
        object : Binder() {
            override fun onTransact(
                code: Int,
                data: Parcel,
                reply: Parcel?,
                flags: Int,
            ): Boolean {
                when (code) {
                    OPEN -> reply?.writeIntArray(open(data.descriptor()))
                    DRAW -> reply?.writeInt(if (draw(data.readInt(), data.readInt(), data.descriptor())) 1 else 0)
                    else -> return super.onTransact(code, data, reply, flags)
                }
                return true
            }
        }

    override fun onBind(intent: Intent?): IBinder = binder

    // each page's width and height in turn; none for a file that cannot be read
    @Synchronized
    private fun open(file: ParcelFileDescriptor): IntArray {
        val opened =
            try {
                PdfRenderer(file)
            } catch (_: IOException) {
                null
            } catch (_: SecurityException) {
                // it needs a password
                null
            }
        renderer = opened
        return (0 until (opened?.pageCount ?: 0))
            .flatMap { index -> checkNotNull(opened).openPage(index).use { listOf(it.width, it.height) } }
            .toIntArray()
    }

    @Synchronized
    internal fun draw(
        index: Int,
        width: Int,
        into: ParcelFileDescriptor,
    ): Boolean =
        ParcelFileDescriptor.AutoCloseOutputStream(into).use { out ->
            val page = renderer?.openPage(index) ?: return false
            page.use {
                val height = (width.toLong() * it.height / it.width.coerceAtLeast(1)).coerceIn(1, MAX_HEIGHT).toInt()
                val picture = createBitmap(width, height)
                picture.eraseColor(Color.WHITE)
                it.render(picture, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                picture.compress(Bitmap.CompressFormat.PNG, BEST, out).also { picture.recycle() }
            }
        }

    internal companion object {
        const val OPEN = IBinder.FIRST_CALL_TRANSACTION
        const val DRAW = IBinder.FIRST_CALL_TRANSACTION + 1
        private const val MAX_HEIGHT = 8_000L
        private const val BEST = 100

        private fun Parcel.descriptor() = ParcelFileDescriptor.CREATOR.createFromParcel(this)
    }
}

/** [PdfReader] over [PdfService], in a process of its own for each file. Call it off the main thread. */
internal class IsolatedPdfReader(
    private val context: Context,
) : PdfReader {
    override fun open(bytes: ByteArray): PdfFile? {
        val connection = Connection()
        val bound = context.bindService(Intent(context, PdfService::class.java), connection, Context.BIND_AUTO_CREATE)
        val file =
            try {
                if (bound) opened(connection, bytes) else null
            } catch (_: RemoteException) {
                // the file ended the process that read it
                null
            } catch (_: TimeoutException) {
                null
            } catch (_: ExecutionException) {
                null
            }
        if (file == null) context.unbindService(connection)
        return file
    }

    private fun opened(
        connection: Connection,
        bytes: ByteArray,
    ): PdfFile? {
        val binder = connection.binder.get(START_SECONDS, TimeUnit.SECONDS)
        val sizes =
            sealed(bytes).use { file ->
                binder.ask(PdfService.OPEN, { file.writeToParcel(it, 0) }) { it.createIntArray() }
            }
        val pages = (sizes ?: IntArray(0)).asList().chunked(2) { (width, height) -> PdfSize(width, height) }
        if (pages.isEmpty()) return null
        return Drawn(binder, pages) { context.unbindService(connection) }
    }

    // a file with no name, which only the descriptor reaches: the isolated process can read no other
    private fun sealed(bytes: ByteArray): ParcelFileDescriptor {
        val file = File.createTempFile("page", null, context.cacheDir)
        try {
            file.writeBytes(bytes)
            return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
        } finally {
            file.delete()
        }
    }

    private class Connection : ServiceConnection {
        val binder = CompletableFuture<IBinder>()

        override fun onServiceConnected(
            name: ComponentName,
            service: IBinder,
        ) {
            binder.complete(service)
        }

        override fun onServiceDisconnected(name: ComponentName) {
            binder.completeExceptionally(DeadObjectException())
        }
    }

    private class Drawn(
        private val binder: IBinder,
        override val pages: List<PdfSize>,
        private val end: () -> Unit,
    ) : PdfFile {
        override fun draw(
            index: Int,
            width: Int,
        ): ByteArray? {
            val (from, into) = ParcelFileDescriptor.createPipe()
            return ParcelFileDescriptor.AutoCloseInputStream(from).use { picture ->
                val read = CompletableFuture.supplyAsync { picture.readBytes() }
                val drawn =
                    try {
                        into.use { pipe ->
                            binder.ask(PdfService.DRAW, { it.page(index, width, pipe) }) { it.readInt() }
                        }
                    } catch (_: RemoteException) {
                        0
                    }
                read.get().takeIf { drawn == 1 }
            }
        }

        override fun close() = end()

        private fun Parcel.page(
            index: Int,
            width: Int,
            pipe: ParcelFileDescriptor,
        ) {
            writeInt(index)
            writeInt(width)
            pipe.writeToParcel(this, 0)
        }
    }

    private companion object {
        const val START_SECONDS = 10L

        fun <T> IBinder.ask(
            code: Int,
            write: (Parcel) -> Unit,
            read: (Parcel) -> T,
        ): T {
            val data = Parcel.obtain()
            val reply = Parcel.obtain()
            try {
                write(data)
                transact(code, data, reply, 0)
                return read(reply)
            } finally {
                data.recycle()
                reply.recycle()
            }
        }
    }
}
