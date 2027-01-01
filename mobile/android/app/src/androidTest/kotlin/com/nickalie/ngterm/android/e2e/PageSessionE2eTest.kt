package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A page session of a real machine: its row opens its page, the page stays while the connection is away and goes on
 * once the machine is back, and Close leaves the page on its machine.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class PageSessionE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPageSessionOpensStaysThroughALostConnectionAndCloses() =
        with(driver) {
            openANewSession(session)
            run(MACHINE_SCRIPT)
            awaitTerminal("page-ready")
            compose.onNode(hasContentDescription(text(R.string.action_back))).performClick()
            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(MACHINE)
            compose.openMachineCard(MACHINE)
            awaitText(text(R.string.machine_sessions_page_file))
            screenshot("page-row")
            compose.onAllNodesWithText(text(R.string.machine_sessions_page_file))[0].performClick()
            awaitText(TITLE)
            assertEquals("\"docs\"", askPage("document.body.innerText.trim()"))
            screenshot("page-session")

            // the page gives its row a new name, at which the machine drops every connection
            askPage("window.kept = 7; ngterm.request('session.rename', {args: {name: '$RENAMED'}}); 0")
            val lost = text(R.string.page_reconnecting_title, MACHINE)
            awaitText(lost)
            screenshot("page-session-lost")
            assertEquals("the page went with its connection", "7", askPage("window.kept"))
            compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(lost)) == 0 }
            assertEquals("the page loaded again", "7", askPage("window.kept"))
            screenshot("page-session-back")

            closePage()
            compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(TITLE)) == 0 }
            awaitText(session)
            compose.onNodeWithText(session).assertExists()
            // the row is still on its machine
            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(MACHINE)
            compose.openMachineCard(MACHINE)
            awaitText(text(R.string.machine_sessions_page_file))
        }

    private companion object {
        const val TITLE = "Docs of qa-page"
        const val RENAMED = "qa-cut-now"
        const val CUT_DELAY_S = 3
        const val CUT_FOR_S = 8

        const val MACHINE_SCRIPT =
            WAIT_FOR_PAGES +
                "echo '<title>$TITLE</title><p>docs' >docs.html\n" +
                "ngtermctl session overlay open --html \"\$PWD/docs.html\" --js --page\n" +
                "d=\$(cd \"\$HOME/../sshd\" && pwd -P)\n" +
                "sp=\$(cat \"\$d/sshd.pid\")\n" +
                "for s in \$(command -v sshd) /usr/sbin/sshd /usr/local/sbin/sshd /usr/bin/sshd; do " +
                "[ -x \"\$s\" ] && break; done\n" +
                "(shown $RENAMED; sleep $CUT_DELAY_S\n" +
                "kill -9 \$(for c in \$(pgrep -P \"\$sp\"); do pgrep -P \"\$c\"; echo \"\$c\"; done) \"\$sp\"\n" +
                "sleep $CUT_FOR_S\n" +
                "env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin \"\$s\" -D -f \"\$d/sshd_config\" -E \"\$d/sshd.log\" " +
                "</dev/null >/dev/null 2>&1 &) &\n" +
                "printf '%s-%s\\n' page ready\n"
    }
}
