package com.nickalie.ngterm.android.page

import androidx.core.text.htmlEncode
import com.nickalie.ngterm.core.ffi.PageFile

/** A page of a PDF file, in points. */
internal data class PdfSize(
    val width: Int,
    val height: Int,
)

/** A PDF file, from before it is read until it is closed. */
internal interface PdfFile {
    /** Reads the file in [bytes], and waits for it: the size of each page, or none when it cannot be read. */
    fun read(bytes: ByteArray): List<PdfSize>

    /** Page [index] (from 0) drawn [width] pixels wide, as a PNG; `null` when it cannot be drawn. */
    fun draw(
        index: Int,
        width: Int,
    ): ByteArray?

    /** Lets go of the file, on any thread and without a wait. What still reads or draws it gets nothing. */
    fun close()
}

/** Makes what reads one PDF file. */
internal fun interface PdfReader {
    /** A file to read. */
    fun make(): PdfFile
}

/**
 * The PDF file of a page as a document of pictures, one for each of its pages: Android's web view shows no PDF, and the
 * desktop's viewer is a part of its own web engine. A file of [reader] draws the pages as the web view comes to them.
 * The web view opens a file and asks for its pictures on threads of its own, and [close] comes on the main thread.
 */
internal class PdfPages(
    private val reader: PdfReader,
    private val words: PageWords,
) {
    private class Open(
        val number: Int,
        val file: PdfFile,
        val pages: Int,
    )

    @Volatile private var open: Open? = null

    // the file that is read now: the open one still gives its pictures, and stays if this one cannot be read
    private var coming: PdfFile? = null
    private var closed = false

    /** Why a file shows nothing. */
    val unreadable: String get() = words.unreadablePdf

    /** The document of the PDF file in [bytes], whose pictures are at [origin]; `null` when it cannot be read. */
    fun open(
        bytes: ByteArray,
        origin: String,
    ): String? {
        val file = begin() ?: return null
        // outside the lock: a file can take as long as it likes, and the page may close meanwhile
        val pages = file.read(bytes)
        return take(file, pages.size)?.let { document(pages, "$origin$PATH$it") }
    }

    // the document whose pictures of [pages] are under [address]
    private fun document(
        pages: List<PdfSize>,
        address: String,
    ): String {
        val pictures =
            pages.withIndex().joinToString("\n") { (index, size) ->
                val label = words.pdfPage(index + 1, pages.size).htmlEncode()
                """<img src="$address/$index" alt="$label" loading="lazy" """ +
                    """width="${size.width}" height="${size.height}">"""
            }
        return "<!doctype html><html><head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>$STYLE</style></head>" +
            "<body>\n$pictures\n</body></html>"
    }

    // the next file to read, in the place of one that is still read; none once the page is closed
    @Synchronized
    private fun begin(): PdfFile? {
        if (closed) return null
        coming?.close()
        return reader.make().also { coming = it }
    }

    // puts [file], now read, in the place of the open one, and returns its number; none when it has no [pages], or when
    // the page closed or began another file meanwhile
    @Synchronized
    private fun take(
        file: PdfFile,
        pages: Int,
    ): Int? {
        val wanted = coming === file
        if (wanted) coming = null
        if (!wanted || pages == 0) {
            file.close()
            return null
        }
        val before = open
        before?.file?.close()
        return ((before?.number ?: 0) + 1).also { open = Open(it, file, pages) }
    }

    /** The picture at [address], or `null` when it is none of the open file's. */
    fun image(address: String): PageFile? {
        val (document, index) = PICTURE.find(address)?.destructured ?: return null
        val now = open?.takeIf { document.toIntOrNull() == it.number }
        val page = index.toIntOrNull()?.takeIf { now != null && it < now.pages }
        return page?.let { now?.file?.draw(it, PIXELS) }?.let { PageFile("image/png", it) }
    }

    /** Lets go of the open file and of one that is still read, and opens no other. */
    @Synchronized
    fun close() {
        closed = true
        coming?.close()
        coming = null
        open?.file?.close()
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
