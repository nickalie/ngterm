package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.ffi.PageCommand
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/** What the device's web view loads before the user goes anywhere: nothing, whatever a page asks it to load ahead. */
@RunWith(AndroidJUnit4::class)
class PageAheadDeviceTest {
    private val device = PageDevice()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(device)

    // another program on the loopback, which no page may reach
    private val other = LocalSite { LocalSite.page("") }

    @After
    fun stop() {
        other.close()
    }

    // a page that has the web view load each of its links ahead, each with an eagerness of its own; with [header], the
    // rules are in files that a header names, and one of these files is behind a redirect
    private fun eager(
        evil: String,
        header: Boolean,
    ): LocalSite {
        val kinds = listOf("immediate", "eager", "moderate", "conservative")

        fun rules(kind: String) =
            kinds.joinToString(",", "\"$kind\":[", "]") { """{"urls":["/r/$kind-$it"],"eagerness":"$it"}""" }
        val rules = "{${rules("prefetch")},${rules("prerender")}}"
        val links =
            kinds.joinToString("") { "<a href=/r/prefetch-$it style='display:block;height:80px'>$it</a>" } +
                "<a href=/next style='display:block;height:80px'>next</a>"
        val next = """{"prefetch":[{"urls":["/next"],"eagerness":"immediate"}]}"""
        val inline = "<script type=speculationrules>$rules</script><script type=speculationrules>$next</script>"
        val head = "<!doctype html><meta name=viewport content='width=device-width'><style>body{margin:0}</style>"
        val named = """Speculation-Rules: "/rules", "/next-rules", "/r/rules""""
        return LocalSite { path ->
            when {
                path.startsWith("/r/") -> LocalSite.to("$evil${path.substring(2)}")
                path == "/rules" -> LocalSite.page(rules, "application/speculationrules+json")
                path == "/next-rules" -> LocalSite.page(next, "application/speculationrules+json")
                path != "/" -> LocalSite.page("<title>$path</title>")
                header -> LocalSite.page("$head$links", header = named)
                else -> LocalSite.page("$head$inline$links")
            }
        }
    }

    @Test
    fun nothingLoadsAheadOfANavigationAndTheNavigationStillGoes() {
        for (header in listOf(false, true)) {
            for (javascript in listOf(true, false)) {
                eager(other.origin, header).use { loadsNothingAhead(it, header, javascript) }
            }
        }
    }

    private fun loadsNothingAhead(
        own: LocalSite,
        header: Boolean,
        javascript: Boolean,
    ) {
        val case = "header $header, javascript $javascript"
        val page = device.page("ahead-$header-$javascript", forwarded(own, javascript = javascript))
        page.shows(PageCommand.Load("${own.origin}/"))
        // else there is nothing to refuse
        if (header) PageDevice.await("$case: no rules: ${own.paths()}") { own.paths().containsAll(NAMED) }
        // a finger on a link has the web view load the two less eager kinds
        repeat(LINKS) { page.touch(40f, 40f + 80f * it, tap = false) }
        Thread.sleep(MARGIN_MS)
        assertEquals("$case: another program was asked", emptyList<String>(), other.asked.map { it.head })
        assertEquals("$case: asked ahead", emptyList<String>(), own.paths().filter { "/next" == it })
        page.touch(40f, 40f + 80f * LINKS)
        PageDevice.await("$case: the link leads nowhere: ${own.paths()}") { "/next" in own.paths() }
        page.awaitTrue("document.title === '/next'")
        page.end()
    }

    private companion object {
        const val MARGIN_MS = 3_000L
        const val LINKS = 4
        val NAMED = listOf("/rules", "/next-rules")
    }
}
