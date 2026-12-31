package com.nickalie.ngterm.android.page

import android.content.Context
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.net.http.SslCertificate
import android.net.http.SslError
import android.os.Looper
import android.os.Message
import android.view.View
import android.view.ViewGroup
import android.webkit.FakeRenderProcessGoneDetail
import android.webkit.FakeWebResourceError
import android.webkit.GeolocationPermissions
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.SslErrorHandler
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakePage
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageCookie
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageSetup
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowWebView
import org.robolectric.util.ReflectionHelpers
import java.io.File
import java.lang.reflect.Proxy
import java.util.Date

/**
 * A page's web view as its setup and the core's commands make it, over a web view that loads nothing: what it is told
 * and what it tells. What a real one lets a page do is PageLimitsDeviceTest's.
 */
@RunWith(AndroidJUnit4::class)
class WebPageBrowserTest {
    @get:Rule
    val dir = TemporaryFolder()

    private val app = ApplicationProvider.getApplicationContext<Context>()
    private val core = FakeMobileCore()
    private val engine = FakeEngine()
    private val offers = mutableListOf<String>()
    private val broken = mutableListOf<Boolean>()
    private var closes = 0
    private var downloads = 0
    private val file = "ngterm-page://page-1/index.html"
    private val own = "https://page-1.page.ngterm.invalid"

    private val marker by lazy { File(dir.root, "pages") }

    private inner class Host : PageHost {
        override fun offer(address: String) {
            offers += address
        }

        override fun close() {
            closes += 1
        }

        override fun broken(broken: Boolean) {
            this@WebPageBrowserTest.broken += broken
        }

        override fun downloadRefused() {
            downloads += 1
        }
    }

    private class Camera : PermissionRequest() {
        var denied = 0

        override fun getOrigin(): Uri = Uri.EMPTY

        override fun getResources() = arrayOf(RESOURCE_VIDEO_CAPTURE)

        override fun grant(resources: Array<String>) = error("granted")

        override fun deny() {
            denied += 1
        }
    }

    private object NoProfiles : PageStores.Profiles {
        override fun names() = emptyList<String>()

        override fun delete(name: String) = Unit
    }

    private object NoPdf : PdfFile {
        override fun read(bytes: ByteArray) = emptyList<PdfSize>()

        override fun draw(
            index: Int,
            width: Int,
        ) = null

        override fun close() = Unit
    }

    private class FakeEngine : PageEngine {
        var supported = true
        var cookieIn: (() -> Unit)? = null
        val stores = mutableListOf<String>()
        val wiped = mutableListOf<String>()

        // what the last web view runs when its process gives no answer
        var silent: () -> Unit = {}

        // the end of a wipe, which a test that sets [slow] tells itself
        var slow = false
        val wipes = mutableListOf<() -> Unit>()
        val cookies = mutableListOf<Pair<String, PageCookie>>()
        val scripts = mutableListOf<StartScript>()
        val listened = mutableListOf<String>()

        override fun supported(context: Context) = supported

        override fun open(
            web: WebView,
            store: String,
        ) {
            stores += store
        }

        override fun setCookie(
            store: String,
            address: String,
            cookie: PageCookie,
            done: () -> Unit,
        ) {
            cookies += address to cookie
            cookieIn = done
        }

        override fun cookies(store: String): (String) -> String? = { null }

        override fun listen(
            web: WebView,
            name: String,
            origin: String,
            take: (PagePost) -> Unit,
        ) {
            listened += origin
        }

        override fun addScript(
            web: WebView,
            script: StartScript,
        ): () -> Unit {
            scripts += script
            return { scripts -= script }
        }

        override fun watch(
            web: WebView,
            silent: () -> Unit,
        ) {
            this.silent = silent
        }

        override fun wipe(
            store: String,
            done: () -> Unit,
        ) {
            wiped += store
            if (slow) wipes += done else done()
        }
    }

    private fun browser(setup: PageSetup = fakePageSetup()): WebPageBrowser {
        val tools = PageTools(app, engine, PageStores(marker, NoProfiles), { NoPdf })
        core.emit(MobileEvent.PageOpened(fakePage(), setup))
        return WebPageBrowser(fakePage(), setup, core, CoroutineScope(Dispatchers.Unconfined), tools, Host())
    }

    private fun WebPageBrowser.frame() = attach(app) as FrameLayout

    private fun WebPageBrowser.web() = frame().getChildAt(0) as WebView

    private fun reports() = core.calls.filter { it.method == "pageReport" }.map { it.args.last() as PageReport }

    private fun client(web: WebView): WebViewClient = checkNotNull(shadowOf(web).webViewClient)

    private fun chrome(web: WebView): WebChromeClient = checkNotNull(shadowOf(web).webChromeClient)

    // the web view's own calls for a load that comes in whole
    private fun shows(
        web: WebView,
        address: String,
    ) {
        client(web).onPageStarted(web, address, null)
        client(web).doUpdateVisitedHistory(web, address, false)
        client(web).onPageFinished(web, address)
    }

    @Test
    fun aPageHasNoWebViewUntilItLoadsAndThenOneWithNothingOpen() {
        val browser = browser()
        assertEquals(0, browser.frame().childCount)
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        assertEquals("$own/index.html", shadowOf(web).lastLoadedUrl)
        assertEquals(1, engine.stores.size)
        with(web.settings) {
            assertFalse(allowFileAccess)
            assertFalse(allowContentAccess)
            assertFalse(allowFileAccessFromFileURLs)
            assertFalse(allowUniversalAccessFromFileURLs)
            assertFalse(javaScriptCanOpenWindowsAutomatically)
            assertTrue(supportMultipleWindows())
            assertTrue(mediaPlaybackRequiresUserGesture)
        }
        assertEquals(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS, web.importantForAutofill)
        assertTrue(engine.listened.isEmpty())
        browser.perform(PageCommand.Load(file))
        assertSame(web, browser.web())
    }

    @Test
    fun aLoadTellsTheCoreWhatShows() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shows(web, "$own/index.html")
        val reports = reports()
        assertEquals(PageReport.Started, reports.first())
        assertEquals(PageReport.Finished, reports.last())
        assertTrue(PageReport.Committed in reports)
        assertTrue(reports.filterIsInstance<PageReport.Shown>().all { it.address == file && it.title == null })
    }

    @Test
    fun aCookieIsInPlaceBeforeThePageLoads() {
        val cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret")
        val browser = browser(fakePageSetup(javascript = true, contentRules = "[]", cookie = cookie))
        browser.perform(PageCommand.Load("http://127.0.0.1:8080/app"))
        browser.perform(PageCommand.Offer("https://example.com/"))
        val web = browser.web()
        assertEquals(listOf("http://127.0.0.1:8080" to cookie), engine.cookies)
        assertNull(shadowOf(web).lastLoadedUrl)
        assertEquals(emptyList<String>(), offers)
        engine.cookieIn?.invoke()
        assertEquals("http://127.0.0.1:8080/app", shadowOf(web).lastLoadedUrl)
        assertEquals(listOf("https://example.com/"), offers)
        assertTrue(engine.scripts.any { "ws:\\/\\/127.0.0.1:8080" in it.source })
    }

    @Test
    fun aPageLoadsNothingBeforeItsStoreIsEmpty() {
        engine.slow = true
        val cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret")
        val browser = browser(fakePageSetup(javascript = true, contentRules = "[]", cookie = cookie))
        browser.perform(PageCommand.Load("http://127.0.0.1:8080/app"))
        assertEquals(engine.stores, engine.wiped)
        assertNull(shadowOf(browser.web()).lastLoadedUrl)
        assertEquals("the wipe would take the cookie too", 0, engine.cookies.size)
        engine.wipes.single()()
        assertEquals(1, engine.cookies.size)
        assertNull(shadowOf(browser.web()).lastLoadedUrl)
        engine.cookieIn?.invoke()
        assertEquals("http://127.0.0.1:8080/app", shadowOf(browser.web()).lastLoadedUrl)
    }

    @Test
    fun aWebViewThatEndsBeforeItsStoreIsEmptyHoldsNoneOfTheNextOnesCommandsBack() {
        engine.slow = true
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        client(browser.web()).onRenderProcessGone(browser.web(), FakeRenderProcessGoneDetail())
        browser.perform(PageCommand.Load("ngterm-page://page-1/b.html"))
        val web = browser.web()
        engine.wipes[0]()
        assertNull("the second wipe is still on its way", shadowOf(web).lastLoadedUrl)
        engine.wipes[1]()
        assertEquals("$own/b.html", shadowOf(web).lastLoadedUrl)
    }

    @Test
    fun aPageThatClosesBeforeItsStoreIsEmptyGetsNoCookie() {
        engine.slow = true
        val cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret")
        val browser = browser(fakePageSetup(javascript = true, contentRules = "[]", cookie = cookie))
        browser.perform(PageCommand.Load("http://127.0.0.1:8080/app"))
        browser.close()
        engine.wipes[0]()
        assertEquals("the cookie would stay in the store", 0, engine.cookies.size)
    }

    @Test
    fun aWipeOfAWebViewThatEndedDoesNotCountForTheNextOne() {
        engine.slow = true
        val browser = browser()
        repeat(2) {
            browser.perform(PageCommand.Load(file))
            client(browser.web()).onRenderProcessGone(browser.web(), FakeRenderProcessGoneDetail())
        }
        engine.wipes[0]()
        browser.perform(PageCommand.Load(file))
        assertNull("the second wipe is still on its way", shadowOf(browser.web()).lastLoadedUrl)
        engine.wipes.last()()
        assertEquals("$own/index.html", shadowOf(browser.web()).lastLoadedUrl)
    }

    @Test
    fun aRefusedFileFailsOnceWithTheMachinesWords() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        refuses(web, "$own/index.html")
        assertEquals(listOf(PageReport.Started, PageReport.Failed("no such file")), reports())
        assertEquals(listOf(true), broken)
    }

    // the web view's own calls for a file that the machine refuses: no document arrives
    private fun refuses(
        web: WebView,
        address: String,
    ) {
        client(web).shouldInterceptRequest(web, FakeRequest(address, main = true))
        client(web).onPageFinished(web, address)
    }

    @Test
    fun aRefusedFileThatALinkLeadsToLeavesThePageThatShows() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shows(web, "$own/index.html")
        val whole = reports().size
        client(web).shouldOverrideUrlLoading(web, FakeRequest("$own/gone.md", main = true, gesture = true))
        refuses(web, "$own/gone.md")
        val failed = listOf(PageReport.Started, PageReport.Failed("no such file"))
        assertEquals(failed, reports().drop(whole).filter { it !is PageReport.Shown })
        // a step back tells of no load first
        refuses(web, "$own/older.md")
        assertEquals(failed + failed, reports().drop(whole).filter { it !is PageReport.Shown })
        assertEquals("the page still shows", emptyList<Boolean>(), broken)
    }

    @Test
    fun aRetryAsksForTheRefusedFileOfALinkAgain() {
        val browser = browser()
        assertFalse("nothing was refused", browser.retry())
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shows(web, "$own/index.html")
        assertFalse(browser.retry())
        client(web).shouldOverrideUrlLoading(web, FakeRequest("$own/gone.html", main = true, gesture = true))
        refuses(web, "$own/gone.html")
        assertTrue(browser.retry())
        assertEquals("$own/gone.html", shadowOf(web).lastLoadedUrl)
        assertEquals(PageReport.Started, reports().last())
        assertFalse("it is on its way", browser.retry())
    }

    @Test
    fun aRetryOfARefusedStepGoesThatStepAndOneOfAReloadIsTheCores() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val shadow = shadowOf(web)
        listOf("a", "b", "c").forEach { shadow.pushEntryToHistory("$own/$it.html") }
        shows(web, "$own/c.html")
        val loaded = shadow.lastLoadedUrl
        refuses(web, "$own/a.html")
        assertTrue(browser.retry())
        assertEquals("$own/a.html", web.copyBackForwardList().currentItem?.url)
        assertEquals("a new step would drop those ahead", loaded, shadow.lastLoadedUrl)
        shows(web, "$own/a.html")
        refuses(web, "$own/a.html")
        assertFalse(browser.retry())
    }

    @Test
    fun aRetryAsksForAnyRefusedFileButTheOneOfAPdfPageWhoseAddressAnswersOnce() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shows(web, "$own/index.html")
        for (name in listOf("b.pdf", "pdf/2")) {
            core.pages.files["ngterm-page://page-1/$name"] = PageFile("application/pdf", byteArrayOf())
        }
        client(web).shouldOverrideUrlLoading(web, FakeRequest("$own/b.pdf", main = true, gesture = true))
        refuses(web, "$own/b.pdf")
        assertTrue(browser.retry())
        assertEquals("$own/b.pdf", shadowOf(web).lastLoadedUrl)
        // the machine asks for the page's own file
        browser.perform(PageCommand.Load(file))
        refuses(web, "$own/index.html")
        assertTrue(browser.retry())
        browser.perform(PageCommand.Load("ngterm-page://page-1/pdf/2"))
        refuses(web, "$own/pdf/2")
        val failed = PageReport.Failed("this device cannot read the PDF file")
        assertEquals(failed, reports().last { it !is PageReport.Shown })
        assertFalse(browser.retry())
    }

    @Test
    fun aWebViewThatCannotKeepThePagesLimitsShowsNothing() {
        engine.supported = false
        val old = browser()
        old.perform(PageCommand.Load(file))
        assertEquals(0, old.frame().childCount)
        engine.supported = true
        val rules = browser(fakePageSetup(contentRules = "no rules"))
        rules.perform(PageCommand.Show("<p>a"))
        assertEquals(0, rules.frame().childCount)
        assertEquals(
            listOf<PageReport>(
                PageReport.Failed(app.getString(R.string.page_unsupported)),
                PageReport.Failed("this device cannot limit what the page may reach"),
            ),
            reports(),
        )
        assertEquals(emptyList<String>(), engine.stores)
        old.close()
        assertEquals(emptyList<String>(), engine.wiped)
        assertFalse("a page with no store leaves nothing to remove", marker.exists())
    }

    @Test
    fun theScriptsAreReplacedAndABridgeListensAtThePagesOriginAlone() {
        val script = PageScript("first()", null, false, false)
        val browser =
            browser(fakePageSetup(handlers = listOf(PageHandler("ngterm", "app", true)), scripts = listOf(script)))
        browser.perform(PageCommand.Install(listOf(script)))
        browser.perform(PageCommand.Load(file))
        assertEquals(listOf(own), engine.listened)
        assertTrue(engine.scripts.any { "first()" in it.source && it.origins == setOf(own) })
        browser.perform(PageCommand.Install(listOf(script.copy(source = "second()"))))
        assertTrue(engine.scripts.none { "first()" in it.source })
        assertEquals(1, engine.scripts.count { "second()" in it.source })
    }

    @Test
    fun aRunAnswersWithItsTextOrNothing() {
        val browser = browser()
        browser.perform(PageCommand.Run(1u, "a"))
        browser.perform(PageCommand.Load(file))
        val shadow = shadowOf(browser.web())
        browser.perform(PageCommand.Run(2u, "text()"))
        assertEquals("text()", shadow.lastEvaluatedJavascript)
        shadow.lastEvaluatedJavascriptCallback.onReceiveValue("\"a \\\"b\\\"\"")
        browser.perform(PageCommand.Run(3u, "nothing()"))
        shadow.lastEvaluatedJavascriptCallback.onReceiveValue("null")
        browser.perform(PageCommand.Run(4u, "bad()"))
        shadow.lastEvaluatedJavascriptCallback.onReceiveValue("\"")
        val answers = reports().filterIsInstance<PageReport.Answer>()
        assertEquals(listOf(null, "a \"b\"", null, null), answers.map { it.value })
    }

    @Test
    fun theHistoryGoesWhereTheCoreSays() {
        val browser = browser()
        listOf(PageCommand.Back, PageCommand.Forward, PageCommand.Reload).forEach(browser::perform)
        browser.perform(PageCommand.Load(file))
        val shadow = shadowOf(browser.web())
        listOf("one", "two").forEach { shadow.pushEntryToHistory("$own/$it.html") }
        listOf(PageCommand.Back, PageCommand.Forward, PageCommand.Reload).forEach(browser::perform)
        assertEquals(1, shadow.goBackInvocations)
        assertEquals(1, shadow.goForwardInvocations)
        assertEquals(1, shadow.reloadInvocations)
    }

    @Test
    fun aNavigationTheCoreRefusesLoadsNothingAndOneItOffersGoesToTheUser() {
        core.pages.navigations["https://no.example/"] = PageNavigation.Refuse
        core.pages.navigations["https://ask.example/"] = PageNavigation.Offer("https://ask.example/")
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val client = client(web)

        fun stops(
            address: String,
            redirect: Boolean = false,
            main: Boolean = true,
        ) = client.shouldOverrideUrlLoading(web, FakeRequest(address, main, gesture = true, redirect = redirect))
        assertTrue(stops("https://no.example/"))
        assertTrue(stops("https://ask.example/", main = false))
        assertEquals(listOf("https://ask.example/"), offers)
        assertFalse(stops("https://yes.example/", main = false))
        assertFalse(stops("https://yes.example/"))
        assertFalse(stops("https://yes.example/2", redirect = true))
        assertTrue(stops("https://no.example/", redirect = true))
        assertTrue(reports().last() is PageReport.Interrupted)
        val asked = core.calls.filter { it.method == "pageNavigation" }.map { it.args[1] to it.args.last() }
        assertTrue("https://no.example/" to true in asked)
        // where a server sends a load is no click
        assertTrue("https://yes.example/2" to false in asked)
        assertNull(client.shouldInterceptRequest(web, FakeRequest("https://yes.example/a.png")))
    }

    @Test
    fun aFailedLoadSaysWhyAndShowsNoneOfTheWebViewsErrorPage() {
        val browser = browser()
        browser.perform(PageCommand.Load("https://a.example/"))
        val web = browser.web()
        val error = FakeWebResourceError(WebViewClient.ERROR_HOST_LOOKUP)
        client(web).onReceivedError(web, FakeRequest("https://a.example/a.png"), error)
        assertEquals(emptyList<Boolean>(), broken)
        client(web).onReceivedError(web, FakeRequest("https://a.example/", main = true), error)
        client(web).onPageFinished(web, "https://a.example/")
        assertEquals(PageReport.Failed("the page's server was not found"), reports().last())
        assertEquals(listOf(true), broken)
        browser.perform(PageCommand.Load("https://a.example/"))
        val handler = ReflectionHelpers.callConstructor(SslErrorHandler::class.java)
        client(web).onReceivedSslError(web, handler, untrusted("https://a.example/a.png"))
        assertEquals(PageReport.Started, reports().last())
        client(web).onReceivedSslError(web, handler, untrusted("https://a.example/"))
        assertEquals(PageReport.Failed("the page's connection is not secure"), reports().last())
        assertTrue(shadowOf(handler).wasCancelCalled())
    }

    @Suppress("DEPRECATION")
    private fun untrusted(address: String) =
        SslError(SslError.SSL_UNTRUSTED, SslCertificate("a", "b", Date(0), Date(0)), address)

    @Test
    fun aDownloadIsNoPage() {
        val browser = browser()
        browser.perform(PageCommand.Load("https://a.example/zip"))
        val web = browser.web()
        shadowOf(web).downloadListener.onDownloadStart("https://a.example/zip", "", "", "application/zip", 1)
        assertEquals(PageReport.Responded(shows = false), reports().last())
        assertEquals(0, downloads)
        browser.perform(PageCommand.Load("https://a.example/"))
        shows(web, "https://a.example/")
        shadowOf(web).downloadListener.onDownloadStart("https://a.example/zip", "", "", "application/zip", 1)
        assertEquals(PageReport.Finished, reports().last())
        assertEquals(1, downloads)
    }

    @Test
    fun anEndedProcessLeavesTheAppAndTheNextLoadHasANewWebView() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val detail = FakeRenderProcessGoneDetail()
        assertTrue(client(web).onRenderProcessGone(web, detail))
        assertEquals(PageReport.ProcessEnded, reports().last())
        assertEquals(listOf(true), broken)
        assertEquals(0, browser.frame().childCount)
        assertTrue(shadowOf(web).wasDestroyCalled())
        browser.perform(PageCommand.Reload)
        browser.perform(PageCommand.Load(file))
        assertTrue(browser.web() !== web)
        assertEquals(1, engine.stores.toSet().size)
        client(browser.web()).onRenderProcessGone(browser.web(), detail)
        browser.close()
        val store = engine.stores.distinct().single()
        assertEquals("the page keeps its data until it closes", listOf(store, store), engine.wiped)
    }

    private fun settle() = shadowOf(Looper.getMainLooper()).idle()

    @Test
    fun aProcessThatGivesNoAnswerBeforeTheFirstDocumentIsAnEndedOne() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val first = engine.silent
        first()
        assertEquals(PageReport.ProcessEnded, reports().last())
        assertEquals(listOf(true), broken)
        assertEquals(0, browser.frame().childCount)
        browser.perform(PageCommand.Load(file))
        first()
        assertEquals("it was the web view before", PageReport.Started, reports().last())
        val web = browser.web()
        shows(web, "$own/index.html")
        engine.silent()
        assertSame("a page that is busy stays", web, browser.web())
        assertEquals(1, reports().count { it == PageReport.ProcessEnded })
    }

    @Test
    fun aFirstLoadThatIsOverWithNoWordOfHowHasNoProcess() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        chrome(web).onProgressChanged(web, 10)
        settle()
        assertSame(web, browser.web())
        // the web view tells the end of the load first, and then how it ended
        chrome(web).onProgressChanged(web, 100)
        refuses(web, "$own/index.html")
        settle()
        assertEquals(PageReport.Failed("no such file"), reports().last())
        assertSame(web, browser.web())
        browser.perform(PageCommand.Load(file))
        chrome(web).onProgressChanged(web, 100)
        settle()
        assertEquals(PageReport.ProcessEnded, reports().last())
        client(web).onRenderProcessGone(web, FakeRenderProcessGoneDetail())
        assertEquals(0, browser.frame().childCount)
        assertEquals("told once", 1, reports().count { it == PageReport.ProcessEnded })
        browser.perform(PageCommand.Load(file))
        val next = browser.web()
        chrome(next).onProgressChanged(next, 100)
        settle()
        browser.perform(PageCommand.Load(file))
        assertTrue("its process may be gone", shadowOf(next).wasDestroyCalled())
        assertEquals("$own/index.html", shadowOf(browser.web()).lastLoadedUrl)
    }

    @Test
    fun whatTheWebViewSaysLaterOfALoadThatLookedLostCounts() {
        val browser = browser()
        val zip = "https://a.example/zip"
        browser.perform(PageCommand.Load(zip))
        val web = browser.web()
        chrome(web).onProgressChanged(web, 100)
        settle()
        assertEquals(PageReport.ProcessEnded, reports().last())
        shadowOf(web).downloadListener.onDownloadStart(zip, "", "", "application/zip", 1)
        assertEquals(PageReport.Responded(shows = false), reports().last())
        browser.perform(PageCommand.Load(file))
        chrome(web).onProgressChanged(web, 100)
        settle()
        shows(web, "$own/index.html")
        assertEquals(PageReport.Finished, reports().last())
        browser.perform(PageCommand.Load(file))
        assertSame("its process works", web, browser.web())
        assertEquals(listOf(true, false), broken)
    }

    @Test
    fun aForwardedPageLoadsAtAnAddressThatOnlyABrowserReads() {
        for (query in listOf("left={\"a\":1}", "x=a|b^c", "p=100%")) {
            val cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret")
            val browser = browser(fakePageSetup(javascript = true, contentRules = "[]", cookie = cookie))
            val address = "http://user@127.0.0.1:8080/explore?$query"
            browser.perform(PageCommand.Load(address))
            assertEquals("http://127.0.0.1:8080", engine.cookies.last().first)
            engine.cookieIn?.invoke()
            assertEquals(address, shadowOf(browser.web()).lastLoadedUrl)
        }
    }

    @Test
    fun aClosedPageLeavesNothingAndDoesNothing() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val place = FrameLayout(app).apply { addView(browser.frame()) }
        val told = reports().size
        browser.close()
        browser.close()
        assertEquals(0, place.childCount)
        assertEquals("once before its load, and once now", engine.stores + engine.stores, engine.wiped)
        assertTrue(shadowOf(web).wasDestroyCalled())
        browser.perform(PageCommand.Load(file))
        client(web).onPageFinished(web, "$own/index.html")
        assertEquals(told, reports().size)
    }

    @Test
    fun theViewMovesFromOneScreenToTheNextWithItsPage() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val first = FrameLayout(app).apply { addView(browser.attach(app)) }
        val second = FrameLayout(app).apply { addView(browser.attach(app)) }
        assertEquals(0, first.childCount)
        assertSame(web, (second.getChildAt(0) as ViewGroup).getChildAt(0))
        browser.detach()
        assertEquals(0, second.childCount)
        assertEquals(1, core.calls.count { it.args.last() == PageReport.Started })
    }

    @Test
    fun aPageOnALightGroundIsToldSo() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val theme = intArrayOf(android.R.attr.isLightTheme)
        val light = { web.context.obtainStyledAttributes(theme).use { it.getBoolean(0, false) } }
        assertFalse(light())
        browser.wear(Color.WHITE)
        assertTrue(light())
        browser.detach()
        assertTrue(light())
    }

    // the setup of a page that has its colors from the core
    private val colored =
        fakePageSetup(scripts = listOf(PageScript("'color-scheme: dark'", null, false, false)))

    private fun ground(browser: WebPageBrowser): Int {
        shadowOf(Looper.getMainLooper()).idle()
        val frame = (browser.frame().background as ColorDrawable).color
        if (browser.frame().childCount > 0) assertEquals(frame, shadowOf(browser.web()).backgroundColor)
        return frame
    }

    @Test
    fun aDocumentKeepsItsGroundUntilTheNextOneComes() {
        val browser = browser(colored)
        browser.wear(Color.WHITE)
        assertEquals("nothing shows yet", Color.WHITE, ground(browser))
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shows(web, "$own/index.html")
        browser.wear(Color.BLACK)
        refuses(web, "$own/index.html")
        assertEquals("the text of the old theme still shows", Color.WHITE, ground(browser))
        // the new ground is there before the document, whose scripts can ask for it at once
        core.pages.files[file] = PageFile("text/html", byteArrayOf())
        client(web).shouldInterceptRequest(web, FakeRequest("$own/index.html", main = true))
        assertEquals(Color.BLACK, ground(browser))
        shows(web, "$own/index.html")
        browser.wear(Color.WHITE)
        // a document that did not come from the app
        client(web).onPageStarted(web, "https://a.example/", null)
        assertEquals(Color.WHITE, ground(browser))
    }

    @Test
    fun aPageThatEndedOrHasColorsOfItsOwnTakesANewGroundAtOnce() {
        val ended = browser(colored)
        ended.perform(PageCommand.Load(file))
        shows(ended.web(), "$own/index.html")
        ended.wear(Color.WHITE)
        client(ended.web()).onRenderProcessGone(ended.web(), FakeRenderProcessGoneDetail())
        assertEquals(Color.WHITE, ground(ended))
        val other = browser()
        other.perform(PageCommand.Load(file))
        shows(other.web(), "$own/index.html")
        other.wear(Color.WHITE)
        assertEquals("the core does not load it again", Color.WHITE, ground(other))
    }

    @Test
    fun whatAPageMayAskForIsRefused() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val chrome = chrome(web)
        val camera = Camera()
        chrome.onPermissionRequest(camera)
        assertEquals(1, camera.denied)
        var place: Boolean? = null
        chrome.onGeolocationPermissionsShowPrompt(own, GeolocationPermissions.Callback { _, allow, _ -> place = allow })
        assertEquals(false, place)
        var files: Array<Uri>? = arrayOf()
        assertTrue(chrome.onShowFileChooser(web, { files = it }, null))
        assertNull(files)
        closes = 0
        chrome.onCloseWindow(web)
        assertEquals(1, closes)
    }

    @Test
    fun aPagesDialogsAnswerThemselves() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        val chrome = chrome(web)
        var confirmed = 0
        // the SDK hides what a dialog's answer goes to
        val type = Class.forName("android.webkit.JsResult\$ResultReceiver")
        val receiver = Proxy.newProxyInstance(type.classLoader, arrayOf(type)) { _, _, _ -> confirmed += 1 }

        fun result(): JsPromptResult = JsPromptResult::class.java.getDeclaredConstructor(type).newInstance(receiver)
        assertTrue(chrome.onJsAlert(web, own, "a", result()))
        assertTrue(chrome.onJsBeforeUnload(web, own, "a", result()))
        assertEquals(2, confirmed)
        val asked = listOf(result(), result())
        assertTrue(chrome.onJsConfirm(web, own, "a", asked[0]))
        assertTrue(chrome.onJsPrompt(web, own, "a", "b", asked[1]))
        assertTrue(asked.all { shadowOf(it as JsResult).wasCancelled() })
    }

    @Test
    fun aLinkToANewWindowIsDecidedAndNoWindowOpens() {
        core.pages.navigations["https://ask.example/"] = PageNavigation.Offer("https://ask.example/")
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val link = LinkedWebView(app, "https://ask.example/")
        assertFalse(chrome(browser.web()).onCreateWindow(link, false, true, Message()))
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(listOf("https://ask.example/"), offers)
        assertFalse(chrome(browser.web()).onCreateWindow(LinkedWebView(app, null), false, true, Message()))
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(1, offers.size)
    }

    // the web view that names the link in focus
    private class LinkedWebView(
        context: Context,
        private val address: String?,
    ) : WebView(context) {
        override fun requestFocusNodeHref(hrefMsg: Message?) {
            hrefMsg?.data?.putString("url", address)
            hrefMsg?.sendToTarget()
        }
    }

    @Test
    fun aCoreThatStoppedIsNoFailure() {
        val browser = browser()
        core.failNext("pageReport", MobileException.Stopped())
        browser.perform(PageCommand.Load(file))
        assertEquals("$own/index.html", shadowOf(browser.web()).lastLoadedUrl)
    }

    /** A web view whose page has a title: the usual stand-in gives its address for one. */
    @Implements(WebView::class)
    class TitledWebView : ShadowWebView() {
        @Implementation
        override fun getTitle(): String? = given

        companion object {
            var given: String? = null
        }
    }

    @Test
    @Config(shadows = [TitledWebView::class])
    fun theTitleOfADocumentWithNoneIsNotItsAddress() {
        val browser = browser()
        browser.perform(PageCommand.Load(file))
        val web = browser.web()
        shadowOf(web).pushEntryToHistory("$own/index.html")

        fun told(title: String): String? {
            TitledWebView.given = title
            chrome(web).onReceivedTitle(web, title)
            return (reports().last() as PageReport.Shown).title
        }
        assertNull(told("${own.substringAfter("//")}/index.html"))
        assertEquals("The guide", told("The guide"))
    }
}
