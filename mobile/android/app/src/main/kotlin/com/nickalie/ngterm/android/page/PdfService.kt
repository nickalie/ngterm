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
import android.os.Build
import android.os.DeadObjectException
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.Parcelable
import android.os.RemoteException
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import java.util.UUID
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/**
 * Opens PDF files with the system's [PdfRenderer], in an isolated process (the manifest): a machine's file is not
 * trusted, and the process that reads it has no file, no network and none of the app's keys. Each open file is a
 * binder of its own ([Sheets]), so whoever has one file reaches no other.
 */
class PdfService : Service() {
    private val binder =
        object : Binder() {
            override fun onTransact(
                code: Int,
                data: Parcel,
                reply: Parcel?,
                flags: Int,
            ): Boolean {
                if (code != OPEN) return super.onTransact(code, data, reply, flags)
                val sheets = open(data.descriptor())
                reply?.writeIntArray(sheets?.sizes() ?: IntArray(0))
                reply?.writeStrongBinder(sheets)
                return true
            }
        }

    override fun onBind(intent: Intent?): IBinder = binder

    private fun open(file: ParcelFileDescriptor): Sheets? =
        try {
            Sheets(PdfRenderer(file))
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            // it needs a password
            null
        }

    /** The pages of one open file. Its draws are one-way calls, which the system runs one after another. */
    internal class Sheets(
        private val renderer: PdfRenderer,
    ) : Binder() {
        /** Each page's width and height in turn. */
        fun sizes(): IntArray =
            (0 until renderer.pageCount)
                .flatMap { index -> renderer.openPage(index).use { listOf(it.width, it.height) } }
                .toIntArray()

        override fun onTransact(
            code: Int,
            data: Parcel,
            reply: Parcel?,
            flags: Int,
        ): Boolean {
            if (code != DRAW) return super.onTransact(code, data, reply, flags)
            draw(data.readInt(), data.readInt(), data.descriptor())
            return true
        }

        /** Writes page [index], [width] pixels wide, as a PNG [into] a pipe, and closes it. */
        fun draw(
            index: Int,
            width: Int,
            into: ParcelFileDescriptor,
        ) = ParcelFileDescriptor.AutoCloseOutputStream(into).use { out ->
            renderer.openPage(index).use {
                val height = (width.toLong() * it.height / it.width.coerceAtLeast(1)).coerceIn(1, MAX_HEIGHT).toInt()
                val picture = createBitmap(width, height)
                picture.eraseColor(Color.WHITE)
                it.render(picture, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                picture.compress(Bitmap.CompressFormat.PNG, BEST, out)
                picture.recycle()
            }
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

/** [PdfReader] over [PdfService]: each file has a process of its own, or shares one before Android 10. */
internal class IsolatedPdfReader(
    private val context: Context,
) : PdfReader {
    override fun make(): PdfFile = IsolatedPdf(context)
}

private class IsolatedPdf(
    private val context: Context,
) : PdfFile,
    ServiceConnection {
    private val service = CompletableFuture<IBinder>()

    @Volatile private var sheets: IBinder? = null
    private var bound = false
    private var closed = false

    override fun read(bytes: ByteArray): List<PdfSize> =
        try {
            if (bind()) sealed(bytes).use(::open) else emptyList()
        } catch (_: IOException) {
            // the device has no room for the file
            emptyList()
        } catch (_: RemoteException) {
            // the file ended the process that read it
            emptyList()
        } catch (_: ExecutionException) {
            // closed, or the process ended as it started
            emptyList()
        } catch (_: TimeoutException) {
            emptyList()
        }

    @Synchronized
    private fun bind(): Boolean {
        if (closed) return false
        bound = true
        val intent = Intent(context, PdfService::class.java)
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val own = "pdf${UUID.randomUUID().toString().replace("-", "")}"
            context.bindIsolatedService(intent, Context.BIND_AUTO_CREATE, own, Runnable::run, this)
        } else {
            context.bindService(intent, this, Context.BIND_AUTO_CREATE)
        }
    }

    private fun open(file: ParcelFileDescriptor): List<PdfSize> {
        val reply = Parcel.obtain()
        try {
            service.get(START_SECONDS, TimeUnit.SECONDS).send(PdfService.OPEN, reply) { file.writeToParcel(it, 0) }
            val sizes = reply.createIntArray() ?: IntArray(0)
            sheets = reply.readStrongBinder()
            return sizes.asList().chunked(2) { (width, height) -> PdfSize(width, height) }
        } finally {
            reply.recycle()
        }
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

    // this thread itself empties the pipe, which holds far less than a picture; the pipe tells when its writer died
    override fun draw(
        index: Int,
        width: Int,
    ): ByteArray? {
        val file = sheets ?: return null
        return try {
            val (from, into) = ParcelFileDescriptor.createReliablePipe()
            ParcelFileDescriptor.AutoCloseInputStream(from).use { picture ->
                into.use { pipe ->
                    file.send(PdfService.DRAW, null) {
                        it.writeInt(index)
                        it.writeInt(width)
                        // the flag gives the pipe away: only the service says how the picture ended
                        pipe.writeToParcel(it, Parcelable.PARCELABLE_WRITE_RETURN_VALUE)
                    }
                }
                picture.readBytes().takeIf { it.isNotEmpty() }
            }
        } catch (_: IOException) {
            null
        } catch (_: RemoteException) {
            null
        }
    }

    // with no reply to wait for, the call is one-way
    private fun IBinder.send(
        code: Int,
        reply: Parcel?,
        write: (Parcel) -> Unit,
    ) {
        val data = Parcel.obtain()
        try {
            write(data)
            transact(code, data, reply, if (reply == null) IBinder.FLAG_ONEWAY else 0)
        } finally {
            data.recycle()
        }
    }

    @Synchronized
    override fun close() {
        if (closed) return
        closed = true
        service.completeExceptionally(DeadObjectException())
        if (bound) context.unbindService(this)
    }

    override fun onServiceConnected(
        name: ComponentName,
        service: IBinder,
    ) {
        this.service.complete(service)
    }

    override fun onServiceDisconnected(name: ComponentName) {
        service.completeExceptionally(DeadObjectException())
    }

    private companion object {
        const val START_SECONDS = 10L
    }
}
