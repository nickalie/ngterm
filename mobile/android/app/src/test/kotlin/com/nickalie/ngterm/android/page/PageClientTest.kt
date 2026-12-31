package com.nickalie.ngterm.android.page

import android.content.Context
import android.webkit.WebView
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.NO_SUCH_FILE
import com.nickalie.ngterm.core.ffi.PageReport
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

/** What the web view tells of a load that another one of the same address replaced. */
@RunWith(AndroidJUnit4::class)
class PageClientTest {
    private val app = ApplicationProvider.getApplicationContext<Context>()
    private val words = PageWords(app)
    private val addresses = PageAddresses("ngterm-page", "p")
    private val pdf = PdfPages({ error("no PDF file") }, words)
    private val access = PageAccess("p", FakeMobileCore(), addresses, PageLimits(null, null, null), pdf)
    private val reports = mutableListOf<PageReport>()
    private val loads = PageLoads(reports::add, {}, {}, {})
    private val client = PageClient(access, loads, words, offer = {}, onShown = {}, onGone = {})
    private val web = WebView(app)

    @Test
    fun aPageAskedForAgainWhileItLoadsIsStillLoading() {
        val slow = "https://a.example/"
        repeat(2) { loads.begin(slow) }
        // the web view gave up the first load
        client.onPageFinished(web, slow)
        client.onPageStarted(web, slow, null)
        client.doUpdateVisitedHistory(web, slow, false)
        client.onPageFinished(web, slow)
        val whole = listOf(PageReport.Started, PageReport.Started, PageReport.Committed, PageReport.Finished)
        assertEquals(whole, reports)
    }

    @Test
    fun aRefusalWaitsForTheEndOfTheLoadThatGotIt() {
        val gone = "${addresses.origin}/gone"
        repeat(2) { loads.begin(gone) }
        client.shouldInterceptRequest(web, FakeRequest(gone, main = true))
        client.onPageFinished(web, gone)
        assertEquals(listOf<PageReport>(PageReport.Started, PageReport.Started), reports)
        client.onPageFinished(web, gone)
        assertEquals(PageReport.Failed(NO_SUCH_FILE), reports.last())
    }
}
