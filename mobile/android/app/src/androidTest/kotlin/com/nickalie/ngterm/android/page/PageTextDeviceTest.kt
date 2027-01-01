package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.NO_SUCH_FILE
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageText
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TestRule
import org.junit.runner.RunWith

/** A page that shows the text of an HTML file and loads itself, in the device's own web view. */
@RunWith(AndroidJUnit4::class)
class PageTextDeviceTest {
    private val device = PageDevice()

    @get:Rule
    val rules: TestRule = device

    private fun address(id: String) = "ngterm-text://$id/"

    // the file on the machine has [title] now, and [body] in it
    private fun write(
        id: String,
        title: String,
        body: String = "",
    ) {
        val file = PageFile("text/html; charset=utf-8", "<!doctype html><title>$title</title>$body".toByteArray())
        for (query in listOf("", "?a=b")) device.core.pages.files[address(id) + query] = file
    }

    private fun opened(
        id: String,
        javascript: Boolean = false,
    ): PageDevice.Page {
        val text = PageText(address(id), "sandbox allow-downloads allow-forms allow-popups allow-scripts")
        val page = device.page(id, fakePageSetup(javascript, contentRules = NO_NETWORK, text = text))
        page.shows(PageCommand.Load(address(id)))
        return page
    }

    @Test
    fun aPageThatLoadsItselfShowsItsFileAsItIsNow() {
        val ways =
            mapOf(
                "script" to "setTimeout(() => location.reload())",
                "link" to "document.querySelector('a').click()",
                "get" to "document.querySelector('#get').submit()",
                "post" to "document.querySelector('#post').submit()",
            )
        for ((name, way) in ways) {
            write(name, "old", FORMS)
            val page = opened(name)
            write(name, "new")
            page.ask("$way; 0")
            page.awaitTrue("document.title === 'new'")
            page.end()
        }
    }

    @Test
    fun aPageThatRefreshesItselfShowsItsFileAsItIsNow() {
        write("refresh", "old", "<meta http-equiv='refresh' content='1'>")
        val page = opened("refresh")
        write("refresh", "new")
        page.awaitTrue("document.title === 'new'")
    }

    @Test
    fun aStepBackShowsTheFileOfThePageAgain() {
        write("back", "old", "<a href='?a=b' style='position: fixed; inset: 0'>on</a>")
        val page = opened("back")
        // the web view steps back to no document that a page left without the user
        page.touch(TAP, TAP)
        page.awaitTrue("location.search === '?a=b' && document.readyState === 'complete'")
        write("back", "new")
        page.perform(PageCommand.Back)
        page.awaitTrue("location.search === '' && document.title === 'new'")
    }

    @Test
    fun aPageWhoseFileIsGoneStaysAndRetryAsksForTheFileAgain() {
        write("gone", "old", FORMS)
        val page = opened("gone")
        device.core.pages.files
            .clear()
        page.ask("document.querySelector('a').click()")
        val refused = PageReport.Failed(NO_SUCH_FILE)
        PageDevice.await("${page.reports()}") { refused in page.reports() }
        assertEquals("\"old\"", page.ask("document.title"))
        write("gone", "new")
        device.onMain { assertTrue(page.browser.retry()) }
        page.awaitTrue("document.title === 'new'")
    }

    @Test
    fun aPagesTextHasNoOriginAndNoStore() {
        write(
            "origin",
            "text",
            "<script>try { localStorage.a = 1; window.kept = true } catch (error) { window.kept = false }</script>",
        )
        val page = opened("origin", javascript = true)
        assertEquals("\"null false\"", page.ask("origin + ' ' + kept"))
    }

    @Test
    fun aPageWithNoTitleHasNone() {
        val text = PageFile("text/html; charset=utf-8", "<!doctype html><p>a".toByteArray())
        device.core.pages.files[address("untitled")] = text
        val page = opened("untitled")
        val last = page.reports().filterIsInstance<PageReport.Shown>().last()
        assertEquals(address("untitled") to null, last.address to last.title)
    }

    private companion object {
        const val TAP = 100f

        // ngterm-mobile setup.rs's `NO_NETWORK`
        const val NO_NETWORK = """[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}}]"""
        const val FORMS =
            "<a href=''>again</a><form id=get><input name=a value=b></form>" +
                "<form id=post method=post><input name=a value=b></form>"
    }
}
