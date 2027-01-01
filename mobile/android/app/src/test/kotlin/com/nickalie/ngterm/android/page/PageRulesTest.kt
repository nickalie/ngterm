package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.PageCookie
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageText
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** What limits a page before its web view is there: its addresses, the core's rules, its policy and its scripts. */
@RunWith(AndroidJUnit4::class)
class PageRulesTest {
    private val noNetwork =
        """[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},""" +
            """{"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}}]"""
    private val cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret")

    @Test
    fun aPagesOwnFilesHaveAnOriginOfTheirOwnInTheWebView() {
        val addresses = PageAddresses("ngterm-page", "AB-12")
        assertEquals("https://ab-12.page.ngterm.invalid", addresses.origin)
        assertEquals("https://ab-12.page.ngterm.invalid/a.html?b#c", addresses.toWeb("ngterm-page://ab-12/a.html?b#c"))
        assertEquals("ngterm-page://ab-12/a.html?b#c", addresses.toCore("https://ab-12.page.ngterm.invalid/a.html?b#c"))
        assertTrue(addresses.isOwn("https://ab-12.page.ngterm.invalid"))
        // another page's files and a host that only begins the same are not the page's
        assertFalse(addresses.isOwn("https://cd-34.page.ngterm.invalid/a.html"))
        assertFalse(addresses.isOwn("https://ab-12.page.ngterm.invalid.example.com/"))
        assertFalse(addresses.isOwn("https://ab-12.page.ngterm.invalid@example.com/"))
        assertEquals("https://example.com/", addresses.toWeb("https://example.com/"))
        assertEquals("https://example.com/", addresses.toCore("https://example.com/"))
        assertEquals(
            """<img src="https://ab-12.page.ngterm.invalid/a.png">""",
            addresses.inDocument("""<img src="ngterm-page://ab-12/a.png">"""),
        )
    }

    @Test
    fun theCoresRulesBlockWhatTheyNameAndALaterRuleWins() {
        val none = checkNotNull(ContentRules.of(noNetwork))
        assertTrue(none.blocks("https://example.com/"))
        assertTrue(none.blocks("WSS://example.com/"))
        assertFalse(none.blocks("data:text/plain,a"))
        val forward =
            checkNotNull(
                ContentRules.of(
                    """[{"trigger":{"url-filter":"^https?://127\\.0\\.0\\.1"},"action":{"type":"block"}},""" +
                        """{"trigger":{"url-filter":"^https?://127\\.0\\.0\\.1:8080/"},""" +
                        """"action":{"type":"ignore-previous-rules"}}]""",
                ),
            )
        assertTrue(forward.blocks("http://127.0.0.1:9090/"))
        assertFalse(forward.blocks("http://127.0.0.1:8080/a"))
        assertFalse(forward.blocks("https://example.com/"))
    }

    @Test
    fun rulesThatThisAppCannotKeepAreNoRules() {
        val unreadable =
            listOf(
                "no rules",
                """[{"trigger":{"url-filter":"("},"action":{"type":"block"}}]""",
                """[{"trigger":{"url-filter":"a","if-domain":["b"]},"action":{"type":"block"}}]""",
                """[{"trigger":{"url-filter":"a"},"action":{"type":"css-display-none","selector":"p"}}]""",
                """[{"trigger":{"url-filter":"a"},"action":{"type":"make-https"}}]""",
            )
        assertEquals(unreadable.map { null }, unreadable.map(ContentRules::of))
    }

    @Test
    fun thePolicyKeepsAPageInsideItsRulesAndStopsItsScripts() {
        val own = "https://a.page.ngterm.invalid"
        val document = checkNotNull(PagePolicy.of(fakePageSetup(contentRules = noNetwork), own, null))
        assertEquals(
            "default-src 'self' $own data: blob: 'unsafe-inline'; form-action 'none'; script-src 'none'",
            document,
        )
        val web = fakePageSetup(javascript = true, contentRules = "[]", cookie = cookie)
        val forwarded = checkNotNull(PagePolicy.of(web, own, "http://127.0.0.1:8080"))
        // no clear text but to its own server, on which no other port of the phone's loopback answers
        assertEquals(
            listOf("'self'", "http://127.0.0.1:8080", "ws://127.0.0.1:8080", "https:", "wss:", "data:", "blob:"),
            forwarded
                .substringBefore(';')
                .split(' ')
                .drop(1)
                .take(7),
        )
        assertTrue("worker-src blob: data:" in forwarded)
        assertFalse("script-src" in forwarded)
        assertNull(PagePolicy.of(fakePageSetup(javascript = true), own, null))
        assertEquals("script-src 'none'", PagePolicy.of(fakePageSetup(), own, null))
    }

    @Test
    fun aPageOfATextKeepsTheCoresPolicyAndMaySendAFormToItself() {
        val text = PageText("ngterm-text://a/", "sandbox allow-scripts")
        val policy = PagePolicy.of(fakePageSetup(contentRules = noNetwork, text = text), "https://a", null)
        assertEquals(
            "sandbox allow-scripts; default-src 'self' https://a data: blob: 'unsafe-inline'; " +
                "form-action ngterm-text:; script-src 'none'",
            policy,
        )
    }

    @Test
    fun theBridgesHandlerIsANameInTheMainFramesScriptsAlone() {
        val handlers = listOf(PageHandler("ngterm", "app", true))
        val scripts =
            listOf(
                PageScript("window.webkit.messageHandlers.ngterm.postMessage({})", "app", false, false),
                PageScript("everywhere()", null, false, true),
                PageScript("late()", null, true, false),
            )
        val own = "https://a.page.ngterm.invalid"
        val made = PageScripts.atStart(scripts, handlers, "default-src 'none'", own)
        val main = made.last()
        assertEquals(setOf(own), main.origins)
        assertTrue("if (window !== window.top) return;" in main.source)
        assertTrue("const handler0 = handler(\"ngterm\", true);" in main.source)
        assertTrue("handler0.postMessage({})" in main.source)
        assertTrue("atEnd(() => {\nlate()\n});" in main.source)
        // no other script has a way to the app, and none leaves a name in the page
        val others = made.dropLast(1)
        assertTrue(others.none { "handler" in it.source || PageScripts.PORT in it.source })
        assertTrue(others.all { it.origins == setOf("*") })
        assertNotNull(
            others.firstOrNull { "Content-Security-Policy" in it.source && "default-src 'none'" in it.source },
        )
        assertNotNull(others.firstOrNull { "everywhere()" in it.source })
        assertEquals(setOf("*"), PageScripts.atStart(scripts, handlers, null, null).last().origins)
    }
}
