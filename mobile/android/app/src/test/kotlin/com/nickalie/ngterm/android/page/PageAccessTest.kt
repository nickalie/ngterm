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
import java.net.Proxy
import java.net.ProxySelector
import java.net.SocketAddress
import java.net.URI
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch

/** What a page may read, and where it may go: each request and each navigation as the web view asks for it. */
@RunWith(AndroidJUnit4::class)
class PageAccessTest {
    private val core = FakeMobileCore()
    private val addresses = PageAddresses("ngterm-page", "p")
    private val own = addresses.origin
    private val words = PageWords(ApplicationProvider.getApplicationContext<Context>())
    private val pdf = PdfPages({ FakePdf }, words)
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)

    // what the server got with each request
    private val cookies = mutableListOf<String?>()
    private val hosts = mutableListOf<String?>()

    private object FakePdf : PdfFile {
        override fun read(bytes: ByteArray) =
            if (bytes.isEmpty()) emptyList() else listOf(PdfSize(200, 100), PdfSize(100, 200))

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
    fun aFileThatTheMachineRefusesTakesNothingsPlaceAndLeavesItsWords() {
        val access = access()
        assertEquals(NO_CONTENT, access.answer(FakeRequest("$own/gone", main = true))?.statusCode)
        assertEquals(NO_SUCH_FILE, access.refusal("$own/gone#part"))
        assertNull(access.refusal("$own/gone"))
        // a file that is back has no refusal of before
        access.answer(FakeRequest("$own/gone", main = true))
        core.pages.files["ngterm-page://p/gone"] = PageFile("text/html", "<p>a".toByteArray())
        assertEquals("<p>a", access.answer(FakeRequest("$own/gone", main = true)).text())
        assertNull(access.refusal("$own/gone"))
        // an image's refusal is not the page's
        val image = checkNotNull(access.answer(FakeRequest("$own/gone.png")))
        assertThrows(IOException::class.java) { image.data.read() }
        assertNull(access.refusal("$own/gone.png"))
    }

    @Test
    fun nothingLoadsAheadOfANavigation() {
        core.pages.files["ngterm-page://p/a.html"] = PageFile("text/html", "<p>a".toByteArray())
        val access = access()
        val marks = listOf("Sec-Purpose" to "prefetch;prerender", "sec-purpose" to "", "Purpose" to "prefetch")
        for (mark in marks) {
            for (address in listOf("https://yes.example/", "$own/a.html")) {
                val ahead = access.answer(FakeRequest(address, headers = mapOf(mark)))
                assertEquals("$mark $address", 403, ahead?.statusCode)
            }
        }
        assertEquals(emptyList<Any?>(), core.calls.map { it.method })
        assertNull(access.answer(FakeRequest("https://yes.example/", main = true)))
    }

    @Test
    fun aDocumentOfTheCoreIsAtAnAddressThatShowsNowhere() {
        val access = access()
        val first = access.show("""<img src="ngterm-page://p/a.png">""")
        assertEquals("""<img src="$own/a.png">""", access.answer(FakeRequest(first, main = true)).text())
        assertEquals("about:blank", addresses.toCore(first))
        assertEquals("about:blank", addresses.toCore("$first#part"))
        // what a relative link in the document names is a file, which the core refuses or not
        val beside = first.substringBeforeLast('/')
        assertEquals("ngterm-page://p/.ngterm/document/b.html", addresses.toCore("$beside/b.html"))
        val second = access.show("two")
        assertTrue(first != second)
        assertEquals("two", access.answer(FakeRequest(second, main = true)).text())
        assertEquals(emptyList<Any?>(), reads())
    }

    @Test
    fun aPagesTextComesAgainFromTheCoreForEachLoad() {
        val own = "ngterm-text://p/"
        val addresses = PageAddresses("ngterm-page", "p", own)
        val limits = PageLimits(null, "sandbox allow-scripts", null)
        val access = PageAccess("p", core, addresses, limits, pdf)
        for (text in listOf("<p>a", "<p>b")) {
            core.pages.files[own] = PageFile("text/html; charset=utf-8", text.toByteArray())
            val answer = access.answer(FakeRequest("$own#part", main = true))
            assertEquals(text, answer.text())
            assertEquals("sandbox allow-scripts", answer?.responseHeaders?.get("Content-Security-Policy"))
        }
        assertEquals(List(2) { own }, reads())
        core.pages.files["$own?a=b"] = PageFile("text/html", "<p>c".toByteArray())
        assertEquals("<p>c", access.answer(FakeRequest("$own?a=b", main = true, method = "POST")).text())
        // the text is no part of a page, and the file can be gone
        val document = mapOf("Accept" to "text/html")
        assertEquals(NO_CONTENT, access.answer(FakeRequest(own, headers = document))?.statusCode)
        core.pages.files.clear()
        assertEquals(NO_CONTENT, access.answer(FakeRequest(own, main = true))?.statusCode)
        assertEquals(NO_SUCH_FILE, access.refusal(own))
    }

    @Test
    fun aTextAddressThatTheCoreRefusesIsNotRead() {
        val other = "ngterm-text://other/"
        core.pages.navigations[other] = PageNavigation.Refuse
        core.pages.files[other] = PageFile("text/html", "<p>other".toByteArray())
        val addresses = PageAddresses("ngterm-page", "p", "ngterm-text://p/")
        val access = PageAccess("p", core, addresses, PageLimits(null, null, null), pdf)
        assertEquals(PageNavigation.Refuse, access.decide(other, PageTarget.MAIN_FRAME, clicked = true))
        assertEquals(NO_CONTENT, access.answer(FakeRequest(other, main = true, method = "POST"))?.statusCode)
        assertEquals(emptyList<Any?>(), reads())
        // a page with no text of its own has no such address
        assertNull(access().answer(FakeRequest("ngterm-text://p/", main = true)))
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

    // a file that a second read of its address replaces: [reached] when it is read, and it goes on when it is closed
    private class ReplacedPdf : PdfFile by FakePdf {
        val reached = CountDownLatch(1)
        private val closed = CountDownLatch(1)

        override fun read(bytes: ByteArray): List<PdfSize> {
            reached.countDown()
            closed.await()
            return emptyList()
        }

        override fun close() = closed.countDown()
    }

    @Test(timeout = WAIT_MS)
    fun aReadThatAnotherReplacedLeavesNoRefusalForIt() {
        core.pages.files["ngterm-page://p/a.pdf"] = PageFile("application/pdf", byteArrayOf(1))
        val replaced = ReplacedPdf()
        val files = ArrayDeque(listOf(replaced, FakePdf))
        val access = PageAccess("p", core, addresses, PageLimits(null, null, null), PdfPages(files::removeFirst, words))
        val request = FakeRequest("$own/a.pdf", main = true)
        val first = CompletableFuture.supplyAsync { access.answer(request) }
        replaced.reached.await()
        assertEquals(200, access.answer(request)?.statusCode)
        assertEquals(NO_CONTENT, first.get()?.statusCode)
        assertNull("the file shows", access.refusal("$own/a.pdf"))
    }

    @Test(timeout = WAIT_MS)
    fun aReadThatComesAfterTheOneThatReplacedItTakesNothing() {
        core.pages.files["ngterm-page://p/a.pdf"] = PageFile("application/pdf", byteArrayOf(1))
        val access = access()
        val request = FakeRequest("$own/a.pdf", main = true)
        // the machine answers the first read last
        val held = CompletableDeferred<Unit>()
        core.holds["pageResource"] = held
        val first = CompletableFuture.supplyAsync { access.answer(request) }
        while (reads().isEmpty()) Thread.sleep(1)
        while ("pageResource" in core.holds) Thread.sleep(1)
        val html = access.answer(request).text()
        held.complete(Unit)
        assertEquals(NO_CONTENT, first.get()?.statusCode)
        val picture = checkNotNull(Regex("""src="([^"]+/0)"""").find(html)).groupValues[1]
        assertEquals("the file still gives its pictures", "image/png", access.answer(FakeRequest(picture))?.mimeType)
        assertNull(access.refusal("$own/a.pdf"))
    }

    @Test
    fun theRulesHoldForEachRequestAndEachNavigation() {
        val access = access("""[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}}]""")
        assertEquals(NO_CONTENT, access.answer(FakeRequest("https://example.com/a.png"))?.statusCode)
        assertEquals(
            PageNavigation.Refuse,
            access.decide("https://example.com/", PageTarget.MAIN_FRAME, clicked = true),
        )
        // an address that the core offers loads in the browser, where the page's rules do not hold
        val offer = PageNavigation.Offer("https://ask.example/")
        core.pages.navigations["https://ask.example/"] = offer
        assertEquals(offer, access.decide("https://ask.example/", PageTarget.MAIN_FRAME, clicked = true))
        assertEquals(offer, access.decide("https://ask.example/", PageTarget.NEW_WINDOW, clicked = true))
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

    // starts the page's own server, which sends the type and text of [files] and, for [moved], where else to go
    private fun serves(
        files: Map<String, Pair<String, String>>,
        moved: Map<String, String> = emptyMap(),
    ): String {
        server.createContext("/") { exchange ->
            cookies += exchange.requestHeaders.getFirst("Cookie")
            hosts += exchange.requestHeaders.getFirst("Host")
            val path = exchange.requestURI.path
            val (type, text) = files[path] ?: ("text/plain" to "none")
            // no more than it was asked for
            val asked = exchange.requestHeaders.getFirst("Range").removePrefix("bytes=0-")
            val bytes = text.toByteArray().take(asked.toInt() + 1).toByteArray()
            exchange.responseHeaders["Content-Type"] = type
            moved[path]?.let { exchange.responseHeaders["Location"] = it }
            val found = if (path in files) 206 else 404
            exchange.sendResponseHeaders(if (path in moved) 302 else found, bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        server.start()
        return "http://127.0.0.1:${server.address.port}"
    }

    // what a player asks for
    private fun range(address: String) =
        FakeRequest(address, headers = mapOf("Range" to "bytes=0-", "User-Agent" to "test"))

    @Test
    fun aPlaylistOfThePagesOwnServerIsRefused() {
        val origin =
            serves(
                mapOf(
                    "/typed" to ("application/vnd.apple.mpegurl" to "x"),
                    "/marked" to ("text/plain" to "\uFEFF#EXTM3U\n"),
                    "/film" to ("video/mp4" to "film"),
                ),
            )
        val access = access(playlists = Playlists(origin) { "a=b" })
        assertEquals(NO_CONTENT, access.answer(range("$origin/typed"))?.statusCode)
        assertEquals(NO_CONTENT, access.answer(range("$origin/marked"))?.statusCode)
        assertNull(access.answer(range("$origin/film")))
        assertNull(access.answer(range("$origin/none")))
        assertEquals(List(4) { "a=b" }, cookies)
        // no player asks for these, so the server is not asked first
        assertNull(access.answer(FakeRequest("$origin/typed")))
        assertNull(access.answer(range("https://example.com/a.m3u8")))
        // a page that went to another site plays that site's files
        assertNull(access.answer(range("http://wiki.example/film")))
        assertEquals(4, cookies.size)
        assertEquals(NO_CONTENT, access.answer(range("${origin.replace("//", "//a:b@")}/typed"))?.statusCode)
        // nobody saw what a server that is gone would send
        server.stop(0)
        assertEquals(NO_CONTENT, access.answer(range("$origin/film"))?.statusCode)
    }

    // a network that sends each request through the proxy at [address], also one to the phone itself
    private class Proxied(
        private val address: InetSocketAddress,
    ) : ProxySelector() {
        override fun select(uri: URI) = listOf(Proxy(Proxy.Type.HTTP, address))

        override fun connectFailed(
            uri: URI,
            address: SocketAddress,
            error: IOException,
        ) = Unit
    }

    @Test
    fun theAppAsksThePagesServerWithNoNameServerAndNoProxyBetween() {
        val files = mapOf("/film" to ("video/mp4" to "film"), "/list" to ("audio/mpegurl" to "x"))
        val port = serves(files).substringAfterLast(':')
        var proxied = 0
        val proxy = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        proxy.createContext("/") { exchange ->
            proxied += 1
            exchange.sendResponseHeaders(502, -1)
        }
        proxy.start()
        val before = ProxySelector.getDefault()
        ProxySelector.setDefault(Proxied(proxy.address))
        try {
            // no name server knows the second one
            for (host in listOf("app.localhost", "page.invalid", "127.0.0.1")) {
                val origin = "http://$host:$port"
                val access = access(playlists = Playlists(origin) { "a=b" })
                assertNull(host, access.answer(range("$origin/film")))
                assertEquals(host, NO_CONTENT, access.answer(range("$origin/list"))?.statusCode)
                assertEquals(List(2) { "$host:$port" }, hosts.takeLast(2))
            }
        } finally {
            ProxySelector.setDefault(before)
            proxy.stop(0)
        }
        assertEquals("the proxy got the page's cookie", 0, proxied)
        assertEquals(List(6) { "a=b" }, cookies)
    }

    @Test
    fun aMediaFileThatItsServerSendsOnPlaysOnlyFromAPlaceThatIsSafe() {
        val other = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        var asked = 0
        other.createContext("/") { exchange ->
            asked += 1
            exchange.sendResponseHeaders(200, -1)
        }
        other.start()
        val moved =
            mutableMapOf(
                "/to-film" to "/film",
                "/to-tls" to "https://example.com/film",
                "/to-list" to "/list",
                "/to-other" to "http://127.0.0.1:${other.address.port}/",
                "/round" to "/round",
            )
        val origin = serves(mapOf("/film" to ("video/mp4" to "film"), "/list" to ("audio/mpegurl" to "x")), moved)
        // the web view reads this address as the server's own
        moved["/to-short"] = "http://127.1:${server.address.port}/list"
        val access = access(playlists = Playlists(origin) { "a=b" })
        val permitted = moved.keys.filter { access.answer(range("$origin$it")) == null }
        other.stop(0)
        assertEquals(listOf("/to-film", "/to-tls"), permitted)
        assertEquals("another server got the page's cookie", 0, asked)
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
        const val WAIT_MS = 20_000L
    }
}
