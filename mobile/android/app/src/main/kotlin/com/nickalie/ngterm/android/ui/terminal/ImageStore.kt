package com.nickalie.ngterm.android.ui.terminal

import android.graphics.Bitmap
import androidx.core.graphics.createBitmap
import com.nickalie.ngterm.core.ffi.PaneImage
import com.nickalie.ngterm.core.ffi.PaneInterface
import kotlinx.coroutines.withContext
import java.nio.ByteBuffer
import kotlin.coroutines.CoroutineContext

/**
 * The bitmaps of the images on a pane's screen, used on the main thread only. [show] says which images that are, and
 * [load] takes them from the pane, off the main thread; the painter asks for them with [bitmap]. It holds those of the
 * screen shown, and others while they fit in [budget] bytes: a flood of images leaves some of them undrawn, never the
 * app out of memory.
 */
class ImageStore(
    private val budget: Long = BUDGET_BYTES,
) {
    private var now = ScreenImages.None

    /** The images of [now] that the next [load] takes; a new list each time [now] or what is held changes. */
    private var waiting = emptyList<TerminalImage>()

    private val held = HashMap<ImageKey, Held>()

    /** The newest key held of each image id. */
    private val newest = HashMap<Int, ImageKey>()

    /** The images the pane had no pixels for: asking again brings nothing. */
    private val refused = HashSet<ImageKey>()

    /** When each image id last loaded, so one that changes all the time takes its turn after the others. */
    private val loaded = HashMap<Int, Long>()
    private var loads = 0L

    private class Held(
        val image: TerminalImage,
        val bitmap: Bitmap,
    ) {
        val bytes: Long get() = bitmap.allocationByteCount.toLong()
    }

    /** The bytes of the bitmaps held. */
    val bytes: Long get() = held.values.sumOf { it.bytes }

    /**
     * [image]'s pixels; those it had before, while the new ones of the same size load, so an animation never blinks;
     * `null` before the first.
     */
    fun bitmap(image: TerminalImage): Bitmap? = (held[image.key] ?: before(image))?.bitmap

    private fun before(image: TerminalImage): Held? =
        newest[image.key.id]?.let(held::get)?.takeIf { it.image.sameSize(image) }

    /** Whether an image of the screen waits for a [load]. */
    val wants: Boolean get() = waiting.isNotEmpty()

    /** Takes [images] as the screen's. The ones it has already, as most frames bring none, cost nothing. */
    fun show(images: ScreenImages) {
        if (images === now) return
        now = images
        keep()
        waiting = next()
    }

    /** Lets go of every image that [now] no longer lists, but for one whose new pixels are not here yet. */
    private fun keep() {
        val kept = now.images.mapTo(HashSet()) { it.key }
        refused.retainAll(kept)
        val ids = kept.mapTo(HashSet()) { it.id }
        loaded.keys.retainAll(ids)
        for (image in now.shown) {
            if (image.key !in held) before(image)?.let { kept += it.image.key }
        }
        held.keys.retainAll(kept)
        newest.values.retainAll(held.keys)
    }

    /** Lets go of every bitmap, also of those a [load] is reading: a hidden pane holds no pixels. */
    fun clear() {
        held.clear()
        newest.clear()
        refused.clear()
        loaded.clear()
        waiting = next()
    }

    /** The images of [now] to load next, as many as one [load] takes; none when the screen has all that it can. */
    private fun next(): List<TerminalImage> {
        var room = budget - now.shown.sumOf { held[it.key]?.bytes ?: 0L }
        var slots = MAX_BITMAPS - now.shown.count { it.key in held }
        var batch = MAX_IMAGE_BYTES
        return now.shown
            .filter { it.key !in held && it.key !in refused }
            .sortedBy { loaded[it.key.id] ?: -1 }
            .filter {
                val fits = slots > 0 && it.bytes() <= minOf(room, batch)
                if (fits) {
                    room -= it.bytes()
                    batch -= it.bytes()
                    slots--
                }
                fits
            }
    }

    /**
     * Loads images of the screen from [pane], one large one or several small, their bitmaps made on [context]; whether
     * the screen changed.
     */
    suspend fun load(
        pane: PaneInterface,
        context: CoroutineContext,
    ): Boolean {
        val wanted = waiting
        if (wanted.isEmpty()) return false
        val bitmaps = withContext(context) { wanted.map { read(pane, it.key) } }
        // not after a clear while they were read: the store holds nothing then, and these wait again
        val takes = waiting === wanted
        if (takes) take(wanted.zip(bitmaps))
        return takes && bitmaps.any { it != null }
    }

    private fun take(read: List<Pair<TerminalImage, Bitmap?>>) {
        for ((image, bitmap) in read) {
            loaded[image.key.id] = ++loads
            if (bitmap == null) {
                refused += image.key
            } else {
                held[image.key] = Held(image, bitmap)
                newest[image.key.id] = image.key
            }
        }
        keep()
        makeRoom()
        waiting = next()
    }

    /** Lets go of images off the screen, the longest held first, until the rest fits. */
    private fun makeRoom() {
        var over = bytes - budget
        var many = held.size - MAX_BITMAPS
        val shown = now.shown.mapTo(HashSet()) { it.key }
        for (key in held.keys.filter { it !in shown }.sortedBy { loaded[it.id] ?: -1 }) {
            if (over <= 0 && many <= 0) return
            over -= held.remove(key)?.bytes ?: 0L
            many--
        }
    }

    private fun read(
        pane: PaneInterface,
        key: ImageKey,
    ): Bitmap? =
        try {
            pane.image(key.id.toUInt(), key.generation.toULong())?.let(::bitmapOf)
        } catch (_: OutOfMemoryError) {
            // this one image stays undrawn; the text needs none of it
            null
        }

    companion object {
        /** About six screens of a phone. */
        const val BUDGET_BYTES = 64L * 1024 * 1024

        /** The most bitmaps held, however small: each costs more than its pixels. */
        const val MAX_BITMAPS = 1024

        private const val PIXEL_BYTES = 4L

        /** The most the core hands out for one image (`images.rs`'s `MAX_PIXELS`). */
        private const val MAX_IMAGE_BYTES = 16L * 1024 * 1024

        private fun TerminalImage.bytes(): Long = minOf(width.toLong() * height.toLong() * PIXEL_BYTES, MAX_IMAGE_BYTES)

        private fun TerminalImage.sameSize(other: TerminalImage) = width == other.width && height == other.height

        /** [image] as a bitmap (its bytes are laid out as `ARGB_8888` holds them); `null` when they do not fit. */
        fun bitmapOf(image: PaneImage): Bitmap? {
            val width = image.width.toInt()
            val height = image.height.toInt()
            val expected = width.toLong() * height.toLong() * PIXEL_BYTES
            if (width <= 0 || height <= 0 || image.pixels.size.toLong() != expected) return null
            val bitmap = createBitmap(width, height)
            bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(image.pixels))
            // the upload to the graphics processor starts now, not in the frame that first draws it
            bitmap.prepareToDraw()
            return bitmap
        }
    }
}
