package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasText
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The documents that a real machine opens over a session on the phone: a Markdown file, a log that grows, a picture
 * and a PDF file. Each shows what its file holds, the log shows its new lines with no new load, and the terminal shows
 * again after the last page closes. A link to a file that is not there leaves the Markdown file on the screen, and a
 * link to one that is there shows it.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class PageDocumentsE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun theDocumentsOfTheMachineShowAndALogGrows() =
        with(driver) {
            openANewSession(session)
            run(MACHINE_SCRIPT)

            awaitShown("plan.md")
            awaitInPage("document.querySelector('h1').innerText + document.querySelector('td').innerText", "\"PlanA1\"")
            askPage("document.links[0].click()")
            Thread.sleep(MARGIN_MS)
            awaitShown("plan.md")
            awaitInPage("document.querySelector('h1').innerText", "\"Plan\"")
            // a page whose links go nowhere would pass the lines above
            askPage("document.links[1].click()")
            awaitInPage("document.querySelector('h1').innerText", "\"C\"")
            closePage()

            awaitShown("run.log")
            awaitInPage(hasRow(1), "true")
            askPage("window.kept = 7; 0")
            val row = askPage(LAST_ROW).orEmpty().toInt()
            awaitInPage(hasRow(row + 2), "true")
            assertEquals("the log loaded again", "7", askPage("window.kept"))
            closePage()

            awaitShown("dot.gif")
            awaitInPage(PICTURE, "true")
            closePage()

            awaitShown("plan.pdf")
            awaitInPage(PICTURE, "true")
            closePage()
            awaitNoPage("plan.pdf")

            awaitTerminal("all-shown")
        }

    // the page is there and nothing says that it still loads
    private fun SessionLinkDriver.awaitShown(name: String) {
        awaitPage(name)
        val loading = text(R.string.page_loading, name)
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(loading)) == 0 }
    }

    private companion object {
        const val MARGIN_MS = 3_000L
        const val PICTURE = "document.images.length > 0 && document.images[0].naturalWidth > 0"
        const val LAST_ROW = "Math.max(...[...document.body.innerText.matchAll(/row-(\\d+)/g)].map((row) => +row[1]))"

        fun hasRow(row: Int) = "/row-$row\\b/.test(document.body.innerText)"

        // typed into the terminal key by key, so it is short
        const val MACHINE_SCRIPT =
            WAIT_FOR_PAGES +
                "d=\$(mktemp -d); cd \"\$d\"\n" +
                "printf '# Plan\\n\\n| A |\\n|---|\\n| A1 |\\n\\n[b](b.md) [c](c.md)\\n' >plan.md; echo '# C' >c.md\n" +
                "echo R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7 | base64 -d >dot.gif\n" +
                "printf '%%PDF-1.4\\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\\n" +
                "2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\\n" +
                "3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 90 90]>>endobj\\n" +
                "trailer<</Root 1 0 R>>\\n' >plan.pdf\n" +
                "o() { ngtermctl session overlay open \"\$@\" --target \"\$NGTERM_SESSION_ID\"; }\n" +
                "grow() { n=0; while n=\$((n+1)); echo row-\$n >>run.log; [ \$n -lt 2 ] || has run.log; " +
                "do sleep 1; done; }\n" +
                "o --markdown \"\$d/plan.md\" --navigation; shown plan.md; gone plan.md\n" +
                "echo row-0 >run.log; o --text \"\$d/run.log\" --follow-file; grow\n" +
                "o --image \"\$d/dot.gif\"; shown dot.gif; gone dot.gif\n" +
                "o --pdf \"\$d/plan.pdf\"; shown plan.pdf; gone plan.pdf\n" +
                "printf '%s-%s\\n' all shown\n"
    }
}
