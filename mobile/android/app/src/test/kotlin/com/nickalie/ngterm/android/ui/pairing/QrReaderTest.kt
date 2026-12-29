package com.nickalie.ngterm.android.ui.pairing

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

private const val WIDTH = 640
private const val HEIGHT = 480
private const val STRIDE = 704
private const val DARK: Byte = 20
private const val LIGHT = 230.toByte()

/** The scan's reader over pictures laid out as the camera gives them. */
class QrReaderTest {
    // as long as a real code: a key, a host and several fingerprints
    private val text = "ngterm://host?" + (1..12).joinToString("&") { "p$it=" + "aB3-_xY9".repeat(4) }

    // the last row ends with its pixels, as a camera's plane does
    private fun picture(
        dark: Byte,
        light: Byte,
    ): ByteArray {
        val code = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, WIDTH, HEIGHT)
        return ByteArray(STRIDE * (HEIGHT - 1) + WIDTH) { at ->
            val x = at % STRIDE
            if (x < WIDTH && code[x, at / STRIDE]) dark else light
        }
    }

    @Test
    fun aCodeReadsWhicheverOfItsColorsIsTheDarkOne() {
        assertEquals(text, QrReader.read(picture(DARK, LIGHT), STRIDE, WIDTH, HEIGHT))
        assertEquals(text, QrReader.read(picture(LIGHT, DARK), STRIDE, WIDTH, HEIGHT))
    }

    @Test
    fun aPictureWithNoCodeReadsAsNothing() {
        assertNull(QrReader.read(ByteArray(STRIDE * HEIGHT) { LIGHT }, STRIDE, WIDTH, HEIGHT))
    }
}
