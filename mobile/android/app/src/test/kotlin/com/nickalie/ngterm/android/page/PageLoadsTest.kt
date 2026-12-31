package com.nickalie.ngterm.android.page

import com.nickalie.ngterm.core.ffi.PageReport
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** How the main frame's loads read to the core, from the order in which Android's web view tells them. */
class PageLoadsTest {
    private val reports = mutableListOf<PageReport>()
    private val broken = mutableListOf<Boolean>()
    private var downloads = 0
    private val loads = PageLoads(reports::add, broken::add, {}) { downloads += 1 }

    private fun load(address: String) {
        loads.begin(address)
        loads.arrived(address)
        loads.visited()
        loads.finished(address)
    }

    private val whole = listOf(PageReport.Started, PageReport.Committed, PageReport.Finished)

    @Test
    fun aLoadStartsCommitsAndFinishesOnce() {
        load("https://a/")
        // a step in the document and its second end are no load
        loads.visited()
        loads.finished("https://a/#b")
        assertEquals(whole, reports)
        assertEquals(emptyList<Boolean>(), broken)
    }

    @Test
    fun aLoadThatTheWebViewBeganItselfIsTold() {
        // a step back asks nobody first
        loads.arrived("https://a/")
        loads.visited()
        loads.finished("https://a/")
        assertEquals(whole, reports)
    }

    @Test
    fun aFailedLoadLeavesTheErrorPageUntold() {
        load("https://a/")
        reports.clear()
        loads.begin("https://b/")
        loads.arrived("https://b/")
        assertTrue(loads.isLoading("https://b/"))
        loads.failed("no answer")
        loads.finished("https://b/")
        loads.visited()
        loads.failed("again")
        assertEquals(listOf(PageReport.Started, PageReport.Failed("no answer")), reports)
        assertTrue(loads.broken)
        load("https://b/")
        assertFalse(loads.broken)
        assertEquals(listOf(true, false), broken)
    }

    @Test
    fun aRedirectKeepsTheLoadAndARefusedOneEndsIt() {
        loads.begin("http://a/")
        loads.redirected("https://a/")
        loads.arrived("https://a/")
        loads.visited()
        loads.finished("https://a/")
        assertEquals(whole, reports)
        reports.clear()
        loads.begin("https://a/out")
        loads.stopped()
        loads.finished("https://a/out")
        assertEquals(listOf(PageReport.Started, INTERRUPTED), reports)
        reports.clear()
        // a redirect of a load that nobody told of (a form's POST)
        loads.redirected("https://a/in")
        assertEquals(listOf<PageReport>(PageReport.Started), reports)
    }

    @Test
    fun anAnswerWithNothingInItEndsTheLoad() {
        loads.begin("https://a/empty")
        // the end of a load that this one replaced
        loads.finished("https://a/")
        assertEquals(listOf<PageReport>(PageReport.Started), reports)
        loads.finished("https://a/empty")
        assertEquals(listOf(PageReport.Started, INTERRUPTED), reports)
    }

    @Test
    fun aLoadAskedForAgainHasAnEndForEachTimeAndTheLastOneCounts() {
        repeat(3) { loads.begin("https://a/") }
        assertFalse("another address", loads.endedBefore("https://b/"))
        repeat(2) { assertTrue(loads.endedBefore("https://a/")) }
        assertFalse("its own end", loads.endedBefore("https://a/"))
        // the end of each came, or the web view told only that the document is there
        for (ends in 0..1) {
            repeat(2) { loads.begin("https://a/") }
            repeat(ends) { assertTrue(loads.endedBefore("https://a/")) }
            loads.arrived("https://a/")
            loads.visited()
            assertFalse(loads.endedBefore("https://a/"))
            loads.finished("https://a/")
            assertEquals(PageReport.Finished, reports.last())
        }
        // the load before is over, or went to another address
        loads.begin("https://a/")
        loads.stopped()
        loads.begin("https://a/")
        assertFalse(loads.endedBefore("https://a/"))
        loads.begin("https://b/")
        loads.begin("https://a/")
        assertFalse(loads.endedBefore("https://a/"))
    }

    @Test
    fun aFileToDownloadIsNoPage() {
        loads.begin("https://a/zip")
        loads.download("https://a/zip")
        loads.finished("https://a/zip")
        assertEquals(listOf(PageReport.Started, PageReport.Responded(shows = false)), reports)
        assertEquals("the failure says it", 0, downloads)
        reports.clear()
        // a download of a page that shows goes nowhere, and the page stays
        load("https://a/")
        loads.download("https://a/zip")
        assertEquals(whole, reports)
        assertEquals(1, downloads)
    }

    @Test
    fun aDownloadThatTheUserTapsOnAPageThatShowsIsToldAndLeavesIt() {
        load("https://a/")
        reports.clear()
        loads.begin("https://a/zip")
        loads.download("https://a/zip")
        assertEquals(listOf(PageReport.Started, PageReport.Responded(shows = false)), reports)
        assertEquals(1, downloads)
        assertFalse(loads.broken)
        // nothing shows any more
        loads.processEnded()
        loads.download("https://a/zip")
        assertEquals(1, downloads)
    }

    @Test
    fun aRefusedFileIsKnownUntilTheNextLoad() {
        loads.refused("https://a/", "gone")
        assertNull("nothing shows", loads.refused)
        load("https://a/")
        loads.begin("https://b/")
        loads.refused("https://b/", "gone")
        assertEquals(Refused("https://b/", inHistory = false), loads.refused)
        loads.refused("https://c/", "gone")
        assertEquals(Refused("https://c/", inHistory = true), loads.refused)
        loads.begin("https://a/")
        assertNull(loads.refused)
        loads.refused("https://a/", "gone")
        loads.processEnded()
        assertNull(loads.refused)
    }

    @Test
    fun aLoadWaitsUntilItsDocumentComesOrAPageShows() {
        assertFalse("no load", loads.waits)
        loads.begin("https://a/")
        assertTrue(loads.waits)
        loads.arrived("https://a/")
        assertFalse(loads.waits)
        loads.visited()
        loads.finished("https://a/")
        loads.begin("https://b/")
        assertFalse("the page before shows", loads.waits)
    }

    @Test
    fun aLoadThatLookedLostIsTakenBackByWhatComesOfIt() {
        assertFalse("no load", loads.lost())
        loads.begin("https://a/zip")
        assertTrue(loads.lost())
        assertFalse("told once", loads.lost())
        loads.download("https://a/zip")
        val lost = listOf(PageReport.Started, PageReport.ProcessEnded)
        assertEquals(lost + PageReport.Started + PageReport.Responded(shows = false), reports)
        assertFalse(loads.takeDoubt())
        reports.clear()
        loads.begin("https://a/")
        assertTrue(loads.lost())
        // the document comes all the same
        loads.arrived("https://a/")
        loads.visited()
        loads.finished("https://a/")
        assertEquals(lost + whole, reports)
        assertFalse(loads.takeDoubt())
        assertFalse(loads.broken)
        assertFalse("a page shows", loads.lost())
    }

    @Test
    fun aDoubtEndsWithTheNextLoadOrTheProcess() {
        loads.begin("https://a/")
        loads.lost()
        assertTrue(loads.takeDoubt())
        assertFalse(loads.takeDoubt())
        loads.begin("https://a/")
        loads.lost()
        loads.processEnded()
        assertFalse(loads.takeDoubt())
    }

    @Test
    fun anEndedProcessTakesWhatShowed() {
        load("https://a/")
        loads.processEnded()
        assertEquals(PageReport.ProcessEnded, reports.last())
        assertTrue(loads.broken)
        load("https://a/")
        assertFalse(loads.broken)
    }

    private companion object {
        val INTERRUPTED = PageReport.Interrupted("the page sent nothing to show")
    }
}
