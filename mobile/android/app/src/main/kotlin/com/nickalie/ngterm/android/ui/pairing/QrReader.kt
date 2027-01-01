package com.nickalie.ngterm.android.ui.pairing

import com.google.zxing.BinaryBitmap
import com.google.zxing.LuminanceSource
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader

/** Reads the QR code in a camera's picture. */
object QrReader {
    /**
     * The text of the QR code in [luminance], a picture of [width] by [height] pixels whose rows are [stride] bytes
     * apart; `null` with none. A code drawn light on dark, as a terminal draws it, reads too.
     */
    fun read(
        luminance: ByteArray,
        stride: Int,
        width: Int,
        height: Int,
    ): String? {
        val source = PlanarYUVLuminanceSource(luminance, stride, height, 0, 0, width, height, false)
        return decode(source) ?: decode(source.invert())
    }

    private fun decode(source: LuminanceSource): String? =
        try {
            QRCodeReader().decode(BinaryBitmap(HybridBinarizer(source))).text
        } catch (_: ReaderException) {
            null
        }
}
