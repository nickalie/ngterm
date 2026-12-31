package com.nickalie.ngterm.android.ui.terminal

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import androidx.core.graphics.withClip
import kotlin.math.ceil
import kotlin.math.floor

/**
 * Draws one layer of a screen's images, each on its cells: the placements are in the pixels of the terminal's cell, so
 * they are scaled to this view's, whose cell is not a whole number of pixels wide. They are cut at the edges of the
 * grid, which bounds what a flood of them costs (`images.rs`'s `MAX_COVERED_GRIDS`).
 */
class ImagePainter(
    private val font: TerminalFont,
) {
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val source = Rect()
    private val target = RectF()

    /** Draws the placements of [layer] on [screen], those with no bitmap yet left out. */
    fun draw(
        canvas: Canvas,
        screen: TerminalScreen,
        layer: ImageLayer,
        bitmaps: (TerminalImage) -> Bitmap?,
    ) {
        val placements = screen.images.placements.filter { it.layer == layer }
        if (placements.isEmpty()) return
        canvas.withClip(0f, 0f, font.left(screen.columns), font.top(screen.rowCount)) {
            for (placement in placements) draw(this, screen.images, placement, bitmaps(placement.image) ?: continue)
        }
    }

    private fun draw(
        canvas: Canvas,
        images: ScreenImages,
        placement: ImagePlacement,
        bitmap: Bitmap,
    ) {
        val across = if (images.cell.x > 0) font.cellWidth / images.cell.x else 1f
        val down = if (images.cell.y > 0) font.cellHeight.toFloat() / images.cell.y else 1f
        val left = font.left(placement.column) + placement.offset.x * across
        val top = font.top(placement.row) + placement.offset.y * down
        target.set(left, top, left + placement.size.x * across, top + placement.size.y * down)
        part(placement, bitmap)
        canvas.drawBitmap(bitmap, source, target, paint)
    }

    /** The placement's part of its image in the pixels of [bitmap], which can be smaller than the image. */
    private fun part(
        placement: ImagePlacement,
        bitmap: Bitmap,
    ) {
        val from = placement.source
        val across = bitmap.width.toDouble() / placement.image.width
        val down = bitmap.height.toDouble() / placement.image.height
        source.set(
            floor(from.x * across).toInt(),
            floor(from.y * down).toInt(),
            ceil((from.x.toDouble() + from.width) * across).toInt().coerceAtMost(bitmap.width),
            ceil((from.y.toDouble() + from.height) * down).toInt().coerceAtMost(bitmap.height),
        )
    }
}
