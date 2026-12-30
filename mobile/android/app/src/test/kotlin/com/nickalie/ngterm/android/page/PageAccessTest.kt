package com.nickalie.ngterm.android.page

import android.content.Context
import android.webkit.WebResourceResponse
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.NO_SUCH_FILE
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageTarget
import com.sun.net.httpserver.HttpServer
import kotlinx.coroutines.CompletableDeferred
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.IOException
import java.net.InetSocketAddress

/** What a page may read, and where it may go: each request and each navigation as the web view asks for it. */
@RunWith(AndroidJUnit4::class)
class PageAccessTest {
    private val core = FakeMobileCore()
    private val addresses = PageAddresses("ngterm-page", "p")
    private val own = addresses.origin
    private val words = PageWords(ApplicationProvider.getApplicationContext<Context>())
    private val pdf = PdfPages({ bytes -> if (bytes.isEmpty()) null else FakePdf }, words)
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)

    private object FakePdf : PdfFile {
        override val pages = listOf(PdfSize(200, 100), PdfSize(100, 200))

        override fun draw(
            index: Int,
            width: Int,
        ) = byteArrayOf(index.toByte()).takeIf { index == 0 }

        override fun close() = Unit
    }

    private fun access(
        rules: String? = null,
        playlists: Playlists? = null,
        policy: String? = null,
    ) = PageAccess("p", core, addresses, PageLimits(rules?.let(ContentRules::of), policy, playlists), pdf)

    @After
    fun stop() = server.stop(0)

    private fun WebResourceResponse?.text() = checkNotNull(this).data.use { String(it.readBytes()) }

    private fun reads() = core.calls.filter { it.method == "pageResource" }.map { it.args.last() }

    @Test
    fun aPagesOwnFileComesFromItsMachineWithThePagesPolicy() {
        core.pages.files["ngterm-page://p/a.html"] = PageFile("text/html; charset=\"utf-8\"", "<p>a".toByteArray())
        val answer = access(policy = "default-src 'self'").answer(FakeRequest("$own/a.html#b", main = true))
        assertEquals("<p>a", answer.text())
        assertEquals("text/html", answer?.mimeType)
        assertEquals("utf-8", answer?.encoding)
        assertEquals("default-src 'self'", answer?.responseHeaders?.get("Content-Security-Policy"))
        assertEquals("no-store", answer?.responseHeaders?.get("Cache-Control"))
        assertEquals(listOf<Any?>("ngterm-page://p/a.html"), reads())
    }

    @Test
    fun aFileThatTheMachineRefusesBreaksTheLoadAndKeepsItsWords() {
        val access = access()
        val answer = checkNotNull(access.answer(FakeRequest("$own/gone", main = true)))
        assertThrows(IOException::class.java) { answer.data.read() }
        assertEquals(NO_SUCH_FILE, access.refusal("$own/gone"))
        // an image's refusal is not the page's
        access.answer(FakeRequest("$own/gone.png"))
        assertNull(access.refusal("$own/gone.png"))
    }

    @Test
    fun aDocumentOfTheCoreIsAtAnAddressThatShowsNowhere() {
        val access = access()
        val first = access.show("""<img src="ngterm-page://p/a.png">""")
        assertEquals("""<img src="$own/a.png">""", access.answer(FakeRequest(first, main = true)).text())
        assertEquals("about:blank", addresses.toCore(first))
        val second = access.show("two")
        assertTrue(first != second)
        assertEquals("two", access.answer(FakeRequest(second, main = true)).text())
        assertEquals(emptyList<Any?>(), reads())
    }

    @Test
    fun aPdfFileIsADocumentOfPictures() {
        core.pages.files["ngterm-page://p/a.pdf"] = PageFile("application/pdf", byteArrayOf(1))
        core.pages.files["ngterm-page://p/b.pdf"] = PageFile("application/pdf", byteArrayOf())
        val access = access()
        val html = access.answer(FakeRequest("$own/a.pdf", main = true)).text()
        val picture = checkNotNull(Regex("""src="([^"]+/0)" alt="Page 1 of 2"""").find(html)).groupValues[1]
        assertEquals("image/png", access.answer(FakeRequest(picture))?.mimeType)
        val missing = checkNotNull(access.answer(FakeRequest(picture.dropLast(1) + "1")))
        assertThrows(IOException::class.java) { missing.data.read() }
        // a file that is none
        access.answer(FakeRequest("$own/b.pdf", main = true))
        assertEquals("this device cannot read the PDF file", access.refusal("$own/b.pdf"))
        // a page that embeds one gets the file
        assertEquals("application/pdf", access.answer(FakeRequest("$own/a.pdf"))?.mimeType)
    }

    @Test
    fun theRulesHoldForEachRequestAndEachNavigation() {
        val access = access("""[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}}]""")
        assertEquals(NO_CONTENT, access.answer(FakeRequest("https://example.com/a.png"))?.statusCode)
        assertEquals(
            PageNavigation.Refuse,
            access.decide("https://example.com/", PageTarget.MAIN_FRAME, clicked = true),
        )
        assertTrue(core.calls.none { it.method == "pageNavigation" })
        assertEquals(PageNavigation.Allow, access.decide("$own/b.html", PageTarget.MAIN_FRAME, clicked = true))
    }

    @Test
    fun aFormsPostAndAFramesDocumentAreNavigationsToo() {
        core.pages.navigations["https://no.example/"] = PageNavigation.Refuse
        core.pages.navigations["https://ask.example/"] = PageNavigation.Offer("https://ask.example/")
        val access = access()
        val document = mapOf("Accept" to "text/html,application/xhtml+xml")
        val refused =
            listOf(
                FakeRequest("https://no.example/", main = true, method = "POST"),
                FakeRequest("https://no.example/", headers = document),
                FakeRequest("https://ask.example/", headers = document),
            )
        assertEquals(List(3) { NO_CONTENT }, refused.map { access.answer(it)?.statusCode })
        // a GET of the main frame was decided before, and an image is no navigation
        assertNull(access.answer(FakeRequest("https://no.example/", main = true)))
        assertNull(access.answer(FakeRequest("https://no.example/", headers = mapOf("Accept" to "image/png"))))
        assertNull(access.answer(FakeRequest("https://yes.example/", headers = document)))
    }

    @Test
    fun aCoreThatDoesNotAnswerRefuses() {
        core.holds["pageNavigation"] = CompletableDeferred()
        assertEquals(PageNavigation.Refuse, access().decide("https://a/", PageTarget.MAIN_FRAME, clicked = true))
    }

    @Test
    fun aPlaylistOfThePagesOwnServerIsRefused() {
        val cookies = mutableListOf<String?>()
        val bodies =
            mapOf(
                "/typed" to ("application/vnd.apple.mpegurl" to "x"),
                "/marked" to ("text/plain" to "\uFEFF#EXTM3U\n"),
                "/film" to ("video/mp4" to "film"),
            )
        server.createContext("/") { exchange ->
            cookies += exchange.requestHeaders.getFirst("Cookie")
            val (type, body) = bodies[exchange.requestURI.path] ?: ("text/plain" to "")
            val bytes = body.toByteArray()
            exchange.responseHeaders["Content-Type"] = type
            exchange.sendResponseHeaders(if (exchange.requestURI.path in bodies) 206 else 404, bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        server.start()
        val origin = "http://127.0.0.1:${server.address.port}"
        val access = access(playlists = Playlists(origin) { "a=b" })
        val range = mapOf("Range" to "bytes=0-", "User-Agent" to "test")

        fun answer(path: String) = access.answer(FakeRequest("$origin$path", headers = range))
        assertEquals(NO_CONTENT, answer("/typed")?.statusCode)
        assertEquals(NO_CONTENT, answer("/marked")?.statusCode)
        assertNull(answer("/film"))
        assertNull(answer("/none"))
        assertEquals(List(4) { "a=b" }, cookies)
        // no player asks for these, so the server is not asked first
        assertNull(access.answer(FakeRequest("$origin/typed")))
        assertNull(access.answer(FakeRequest("https://example.com/a.m3u8", headers = range)))
        assertEquals(4, cookies.size)
        server.stop(0)
        assertNull(answer("/typed"))
    }

    @Test
    fun wordsOfAFailureAreTheApps() {
        val codes = listOf(-2, -6, -8, -7, -11, -1)
        val said = codes.map(words::failure)
        assertEquals("the page's server was not found", said[0])
        assertEquals(1, said.subList(1, 4).toSet().size)
        assertEquals("the page's connection is not secure", said[4])
        assertNotNull(said[5])
    }

    private companion object {
        const val NO_CONTENT = 204
    }
}
