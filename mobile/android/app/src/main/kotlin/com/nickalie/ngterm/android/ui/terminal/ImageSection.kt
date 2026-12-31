package com.nickalie.ngterm.android.ui.terminal

import java.nio.ByteBuffer

/** Reads the images of a packed row buffer, the section that ends it ([RowBufferReader]). */
internal object ImageSection {
    private const val IMAGE_BYTES = 20
    private const val PLACEMENT_BYTES = 45

    /**
     * Decodes the section at [buffer]'s position.
     *
     * @throws MalformedFrameException for a section cut short, or a placement of an image that it does not list.
     */
    fun read(buffer: ByteBuffer): ScreenImages {
        need(buffer.remaining() >= 2 * Int.SIZE_BYTES)
        val cell = buffer.pair()
        val images =
            List(buffer.count(IMAGE_BYTES)) {
                TerminalImage(ImageKey(buffer.int, buffer.long), buffer.length(), buffer.length())
            }
        return ScreenImages(cell, images, List(buffer.count(PLACEMENT_BYTES)) { placement(buffer, images) })
    }

    private fun placement(
        buffer: ByteBuffer,
        images: List<TerminalImage>,
    ) = ImagePlacement(
        image = images.getOrNull(buffer.int) ?: throw MalformedFrameException("a placement of no image"),
        layer = ImageLayer.entries.getOrElse(buffer.get().toInt()) { ImageLayer.AboveText },
        column = buffer.int,
        row = buffer.int,
        offset = buffer.pair(),
        size = buffer.pair(),
        source = ImageSource(buffer.length(), buffer.length(), buffer.length(), buffer.length()),
    )

    private fun need(fits: Boolean) {
        if (!fits) throw MalformedFrameException("row buffer cut short")
    }

    /** The number of records of [size] bytes that follow. */
    private fun ByteBuffer.count(size: Int): Int {
        need(remaining() >= Int.SIZE_BYTES)
        return int.also { need(it >= 0 && it <= remaining() / size) }
    }

    /** A `u32` length in pixels; one past an `Int` is past any screen. */
    private fun ByteBuffer.length(): Int = int.let { if (it < 0) Int.MAX_VALUE else it }

    private fun ByteBuffer.pair() = PixelPair(length(), length())
}
