package com.nickalie.ngterm.android.ui.terminal

import android.graphics.Bitmap
import com.nickalie.ngterm.core.fake.FakeImage
import com.nickalie.ngterm.core.fake.FakePlacement
import com.nickalie.ngterm.core.fake.RowBufferWriter
import com.nickalie.ngterm.core.ffi.PaneImage
import java.nio.ByteBuffer

/**
 * An image of [width] by [height] pixels, each in its [color] (`0xAARRGGBB`, premultiplied). The core hands out red
 * first, as a device keeps a bitmap; the bitmaps of the tests' own host can keep blue first, and these pixels follow
 * the host, so a picture has its colors. TerminalImageE2eTest holds the core's order to a device's.
 */
fun fakeImage(
    width: Int,
    height: Int,
    color: (x: Int, y: Int) -> Int,
): PaneImage {
    val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
    val colors = IntArray(width * height) { color(it % width, it / width) }
    bitmap.setPixels(colors, 0, width, 0, 0, width, height)
    val pixels = ByteBuffer.allocate(width * height * 4)
    bitmap.copyPixelsToBuffer(pixels)
    return PaneImage(width.toUInt(), height.toUInt(), pixels.array())
}

/** An image all in one [color]. */
fun solidImage(
    width: Int,
    height: Int,
    color: Int,
): PaneImage = fakeImage(width, height) { _, _ -> color }

/** Placements of images as a frame lists them, each [held] by the terminal. */
fun screenImages(
    held: List<FakeImage>,
    placements: List<FakePlacement>,
    cell: Pair<Int, Int> = 10 to 20,
): ScreenImages =
    RowBufferReader
        .read(
            RowBufferWriter(4, 2).images(cell, held, placements).bytes(),
        ).images!!
