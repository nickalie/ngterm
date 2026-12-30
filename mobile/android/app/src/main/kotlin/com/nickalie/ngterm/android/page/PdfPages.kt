package com.nickalie.ngterm.android.page

import androidx.core.text.htmlEncode
import com.nickalie.ngterm.core.ffi.PageFile

/** A page of a PDF file, in points. */
internal data class PdfSize(
    val width: Int,
    val height: Int,
)

/** An open PDF file. */
internal interface PdfFile {
    /** The size of each of its pages. */
    val pages: List<PdfSize>

    /** Page [index] (from 0) drawn [width] pixels wide, as a PNG; `null` when it cannot be drawn. */
    fun draw(
        index: Int,
        width: Int,
    ): ByteArray?

    /** Lets go of the file. */
    fun close()
}

/** Opens PDF files. */
internal fun interface PdfReader {
    /** The file in [bytes], or `null` when it is none, or a locked one. */
    fun open(bytes: ByteArray): PdfFile?
}

/**
 * A PDF file as a document of pictures, one for each page: Android's web view shows no PDF, and the desktop's viewer
 * is a part of its own web engine. [reader] draws the pages as the web view comes to them.
 */
internal class PdfPages(
    private val reader: PdfReader,
    private val words: PageWords,
) {
    private var number = 0

    @Volatile private var open: PdfFile? = null

    /** Why a file shows nothing. */
    val unreadable: String get() = words.unreadablePdf

    /** The document of the PDF file in [bytes], whose pictures are at [origin]; `null` when it cannot be read. */
    @Synchronized
    fun open(
        bytes: ByteArray,
        origin: String,
    ): String? {
        val file = reader.open(bytes) ?: return null
        open?.close()
        open = file
        number += 1
        val pictures =
            file.pages.withIndex().joinToString("\n") { (index, size) ->
                val label = words.pdfPage(index + 1, file.pages.size).htmlEncode()
                """<img src="$origin$PATH$number/$index" alt="$label" loading="lazy" """ +
                    """width="${size.width}" height="${size.height}">"""
            }
        return "<!doctype html><html><head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>$STYLE</style></head>" +
            "<body>\n$pictures\n</body></html>"
    }

    /** The picture at [address], or `null` when it is none of the open file's. */
    fun image(address: String): PageFile? {
        val (document, index) = PICTURE.find(address)?.destructured ?: return null
        val file = open?.takeIf { document.toIntOrNull() == number }
        val page = index.toIntOrNull()?.takeIf { it in file?.pages.orEmpty().indices }
        return page?.let { file?.draw(it, PIXELS) }?.let { PageFile("image/png", it) }
    }

    /** Lets go of the open file. */
    @Synchronized
    fun close() {
        open?.close()
        open = null
    }

    companion object {
        /** Where the pictures are, under the page's own origin. */
        const val PATH = "/.ngterm/pdf/"

        // wide enough to stay sharp at twice a phone's width
        private const val PIXELS = 1600
        private val PICTURE = Regex("""${Regex.escape(PATH)}(\d+)/(\d+)$""")
        private const val STYLE =
            "html{background:#5b6469}body{margin:0;padding:8px 0}img{display:block;width:calc(100% - 16px);" +
                "max-width:900px;height:auto;margin:0 auto 8px;background:#fff}"
    }
}
