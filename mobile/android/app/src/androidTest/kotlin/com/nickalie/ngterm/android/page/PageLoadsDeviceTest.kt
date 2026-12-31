package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageReport
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TestRule
import org.junit.runner.RunWith

/** The order in which the device's own web view tells of a load, as [PageLoads] reads it. */
@RunWith(AndroidJUnit4::class)
class PageLoadsDeviceTest {
    private val device = PageDevice()

    @get:Rule
    val rules: TestRule = device

    @Test
    fun aSlowFirstPageThatIsAskedForAgainStillLoads() {
        val slow = LocalSite.page("<title>slow</title>")
        LocalSite { slow.also { Thread.sleep(SLOW_MS) } }.use { site ->
            val page = device.page("slow", forwarded(site))
            val load = PageCommand.Load("${site.origin}/")
            page.perform(load)
            PageDevice.await("no request") { site.paths().isNotEmpty() }
            // a web view may take a second load that comes at once for the first one
            Thread.sleep(MARGIN_MS)
            page.shows(load)
            val ends = page.reports().filter { it is PageReport.Interrupted || it == PageReport.ProcessEnded }
            assertEquals("${page.reports()}", emptyList<PageReport>(), ends)
            page.awaitTrue("document.title === 'slow'")
        }
    }

    private companion object {
        const val MARGIN_MS = 3_000L
        const val SLOW_MS = 6_000L
    }
}
