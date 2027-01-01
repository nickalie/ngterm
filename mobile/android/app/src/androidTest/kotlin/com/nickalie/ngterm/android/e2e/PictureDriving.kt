package com.nickalie.ngterm.android.e2e

import android.graphics.Bitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertTrue

/** A picture in the top left corner of the terminal, which the image e2e tests share, on top of [SessionLinkDriver]. */
internal object PictureDriving {
    /** The picture is this many pixels wide and high, and a pixel of it is about one of the screen. */
    private const val SIDE = 40
    private const val MIDDLE = 10

    private val QUARTERS = listOf(0xffe62828, 0xff28b43c, 0xff3250e6, 0xfff0c81e).map { it.toInt() }

    /**
     * Clears the screen, and prints a PNG with a color in each quarter: the bytes of `kitten icat` 0.51.1 after a
     * terminal answered that it takes images in the stream only, as a phone does.
     */
    const val PICTURE =
        "printf '\\033[2J\\033[H\\0337\\033[?r\\0338\\r\\033_Ga=T,q=2,f=100,s=40,v=40;" +
            "iVBORw0KGgoAAAANSUhEUgAAACgAAAAoAgMAAADxkFD+AAAADFBMVEXmKCgotDwyUObwyB44n++UAAAAHklEQVR42mNkYGBg" +
            "YAhlYGBgYGKAg+HBZFw1fP0GAK5BAaOQTCIEAAAAAElFTkSuQmCC\\033\\\\\\r\\n'"

    fun SessionLinkDriver.terminal() = hasContentDescription(text(R.string.terminal_description))

    /** Waits until TalkBack says [state] of the terminal, or nothing for `null`. */
    fun SessionLinkDriver.awaitSpoken(state: String?) {
        var spoken: String? = null
        val reached =
            runCatching {
                compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
                    val terminal = compose.onNode(terminal()).fetchSemanticsNode()
                    spoken = terminal.config.getOrNull(SemanticsProperties.StateDescription)
                    spoken == state
                }
            }.isSuccess
        assertTrue("TalkBack says $spoken of the terminal, not $state", reached)
    }

    fun SessionLinkDriver.awaitPicture(where: String) = awaitQuarters(where) { it == QUARTERS }

    fun SessionLinkDriver.awaitNoPicture(where: String) =
        awaitQuarters(where) { shown -> shown.none { it in QUARTERS } }

    private fun SessionLinkDriver.awaitQuarters(
        where: String,
        done: (List<Int>) -> Boolean,
    ) {
        var shown = emptyList<Int>()
        val reached =
            runCatching {
                compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
                    shown = quarters(compose.onNode(terminal()).captureToImage().asAndroidBitmap())
                    done(shown)
                }
            }.isSuccess
        assertTrue("$where: the quarters were ${shown.map { "%08x".format(it) }}", reached)
    }

    /** The pixels in the middle of the picture's four quarters. */
    private fun quarters(screen: Bitmap): List<Int> =
        listOf(MIDDLE, SIDE - MIDDLE).flatMap { y -> listOf(MIDDLE, SIDE - MIDDLE).map { x -> screen.getPixel(x, y) } }
}
