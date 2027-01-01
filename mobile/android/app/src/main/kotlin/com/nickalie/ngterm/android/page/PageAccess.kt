package com.nickalie.ngterm.android.page

import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.PageException
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageTarget
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/** What keeps a page off what it may not reach: the core's [rules], the [policy] made of them, and its [playlists]. */
internal class PageLimits(
    val rules: ContentRules?,
    val policy: String?,
    val playlists: Playlists?,
)

/**
 * What the page [page] may read and where it may go: the core's answers, which this class only asks for. It serves
 * the page's own files, keeps its [limits], and has each navigation decided before anything loads; nothing loads ahead
 * of a navigation. The web view asks on threads of its own; [decide] also runs on the main thread, for at most
 * [DECIDE_MS].
 */
internal class PageAccess(
    private val page: String,
    private val core: MobileCoreInterface,
    private val addresses: PageAddresses,
    private val limits: PageLimits,
    private val pdf: PdfPages,
) {
    // why the machine refused a file, by its address: the web view's own words for that failure say nothing
    private val refusals = ConcurrentHashMap<String, String>()

    // the number of the main frame's last read: one before it can still go on, but its load was replaced
    private val reads = AtomicInteger()

    @Volatile private var document = Document(0, "")

    /** The address of the core's own load, as the web view names it. */
    @Volatile var opened: String? = null

    /** Whether the page is a PDF file: the core gives each load of it an address of its own, which answers once. */
    @Volatile
    var isPdf = false
        private set

    private class Document(
        val number: Int,
        val html: String,
    )

    /** Takes [html] for the page's document, and returns the address that the web view loads it from. */
    fun show(html: String): String {
        val next = Document(document.number + 1, addresses.inDocument(html))
        document = next
        return addresses.document(next.number)
    }

    /** Why the machine refused the file at [address], in its words; `null` when that is not why it failed. */
    fun refusal(address: String): String? = refusals.remove(address.substringBefore('#'))

    /** What the core says of a navigation to [address], which the user [clicked] for or not. */
    fun decide(
        address: String,
        target: PageTarget,
        clicked: Boolean,
    ): PageNavigation {
        val named = addresses.toCore(address)
        val answer =
            runBlocking {
                withTimeoutOrNull(DECIDE_MS) { core.pageNavigation(page, named, target, clicked) }
            }
        // the rules limit what loads here: an address that the core only offers loads elsewhere
        val blocked = answer == PageNavigation.Allow && limits.rules?.blocks(named) == true
        return answer?.takeUnless { blocked } ?: PageNavigation.Refuse
    }

    /** The answer to [request], or `null` when the web view may send it on to the network. */
    fun answer(request: WebResourceRequest): WebResourceResponse? {
        val address = request.url.toString()
        return when {
            request.isAhead -> refusedAhead()
            addresses.isOwn(address) -> own(address.substringBefore('#'), request.isForMainFrame)
            limits.rules?.blocks(address) == true -> refused()
            addresses.isText(address) && !request.isForMainFrame -> refused()
            !mayGo(request, address) -> refused()
            addresses.isText(address) -> read(address.substringBefore('#'), main = true)
            limits.playlists?.permit(request) == false -> refused()
            else -> null
        }
    }

    // the web view asks for a navigation's decision only when a GET takes the main frame somewhere: a form's POST and
    // a frame's document come here alone
    private fun mayGo(
        request: WebResourceRequest,
        address: String,
    ): Boolean {
        val target =
            when {
                request.isForMainFrame -> PageTarget.MAIN_FRAME.takeIf { request.method != "GET" }
                else -> PageTarget.SUBFRAME.takeIf { request.wantsDocument }
            } ?: return true
        return decide(address, target, clicked = false) == PageNavigation.Allow
    }

    private fun own(
        address: String,
        main: Boolean,
    ): WebResourceResponse {
        val shown = document
        return when {
            address == addresses.document(shown.number) -> file(PageFile(HTML, shown.html.toByteArray()))
            address.startsWith("${addresses.origin}${PdfPages.PATH}") -> pdf.image(address)?.let(::file) ?: failed()
            else -> read(address, main)
        }
    }

    private fun read(
        address: String,
        main: Boolean,
    ): WebResourceResponse {
        val number = if (main) reads.incrementAndGet() else 0
        val last = { number == reads.get() }
        return try {
            val read = runBlocking { core.pageResource(page, addresses.toCore(address)) }
            if (main && last()) refusals -= address
            if (main && read.mimeType.startsWith(PDF)) pictures(address, read, last) else file(read)
        } catch (error: PageException.Refused) {
            if (main) fileRefused(address, error.reason, last) else failed()
        }
    }

    // the web view shows no PDF file: its pages' pictures stand for it. Only the [last] read may close the file before
    private fun pictures(
        address: String,
        read: PageFile,
        last: () -> Boolean,
    ): WebResourceResponse {
        if (address == opened) isPdf = true
        val document = if (last()) pdf.open(read.bytes, addresses.origin) else null
        return document?.let { file(PageFile(HTML, it.toByteArray())) } ?: fileRefused(address, pdf.unreadable, last)
    }

    // the main frame keeps the document that it shows. An answer that breaks as it is read would take it away. Only the
    // [last] read leaves its [reason], which the next load of the address would else take for its own
    private fun fileRefused(
        address: String,
        reason: String,
        last: () -> Boolean,
    ): WebResourceResponse {
        if (last()) refusals[address] = reason
        return refused()
    }

    private fun file(file: PageFile): WebResourceResponse {
        val type = file.mimeType.substringBefore(';').trim()
        val charset = CHARSET.find(file.mimeType)?.groupValues?.get(1)
        val headers =
            buildMap {
                put("Cache-Control", "no-store")
                limits.policy?.let { put("Content-Security-Policy", it) }
            }
        return WebResourceResponse(type, charset, OK, "OK", headers, ByteArrayInputStream(file.bytes))
    }

    private companion object {
        const val DECIDE_MS = 2_000L
        const val PDF = "application/pdf"
        const val HTML = "text/html; charset=utf-8"
        const val OK = 200
        const val NO_CONTENT = 204
        const val FORBIDDEN = 403
        val CHARSET = Regex("""charset="?([\w-]+)""", RegexOption.IGNORE_CASE)

        // a frame's document is what a browser asks for with this type first
        val WebResourceRequest.wantsDocument: Boolean
            get() = requestHeaders["Accept"]?.startsWith("text/html") == true

        // the browser marks each request that it makes before the user goes anywhere, and no page can take the mark off
        val WebResourceRequest.isAhead: Boolean
            get() = requestHeaders.keys.any { it.equals("Sec-Purpose", true) || it.equals("Purpose", true) }

        fun answered(status: Int) =
            WebResourceResponse("text/plain", null, status, "Refused", emptyMap(), ByteArrayInputStream(byteArrayOf()))

        // an answer with nothing in it leaves a frame as it is, and shows no error page
        fun refused() = answered(NO_CONTENT)

        // the web view follows a redirect of such a request and asks neither the app nor the page's policy, so none
        // goes out. An answer that is no success is not kept: the navigation itself, when it comes, asks again
        fun refusedAhead() = answered(FORBIDDEN)

        // the web view fails a load whose answer it cannot read, as it does with one that the network broke
        fun failed() = WebResourceResponse("text/plain", null, Broken)
    }

    private object Broken : InputStream() {
        override fun read(): Int = throw IOException("no such file")
    }
}
