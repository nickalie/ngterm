package com.nickalie.ngterm.android.ui.terminal

/** What names an image's pixels: new pixels under an old [id] have another [generation]. */
data class ImageKey(
    val id: Int,
    val generation: Long,
)

/** An image the pane's terminal holds, [width] by [height] pixels large (its pixels can come scaled down). */
data class TerminalImage(
    val key: ImageKey,
    val width: Int,
    val height: Int,
)

/** Where an image is drawn, as Ghostty's three layers. */
enum class ImageLayer {
    BelowBackground,
    BelowText,
    AboveText,
}

/** A size or a place in pixels. */
data class PixelPair(
    val x: Int,
    val y: Int,
)

/** The part of an image that a placement shows, in the image's listed size. */
data class ImageSource(
    val x: Int,
    val y: Int,
    val width: Int,
    val height: Int,
)

/**
 * One image on the screen: its first cell (negative when that is off the screen), and its offset from there and its
 * size in the pixels of [ScreenImages.cell].
 */
data class ImagePlacement(
    val image: TerminalImage,
    val layer: ImageLayer,
    val column: Int,
    val row: Int,
    val offset: PixelPair,
    val size: PixelPair,
    val source: ImageSource,
)

/**
 * The images of a frame: the size of the cell that the placements were computed with, every image the terminal holds,
 * and the placements bottom to top.
 */
data class ScreenImages(
    val cell: PixelPair,
    val images: List<TerminalImage>,
    val placements: List<ImagePlacement>,
) {
    /** The images with a placement on the screen, each once. */
    val shown: Set<TerminalImage> = placements.mapTo(LinkedHashSet()) { it.image }

    companion object {
        val None = ScreenImages(PixelPair(0, 0), emptyList(), emptyList())
    }
}
