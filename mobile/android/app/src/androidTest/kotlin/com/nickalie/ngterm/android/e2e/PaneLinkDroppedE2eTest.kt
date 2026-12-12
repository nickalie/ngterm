package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The phone's link to its machine drops while it shows a session: a panel along the pane's bottom says the connection
 * to the machine is lost, that the app reconnects and that a tap retries now, and ssh's reason; the last screen stays
 * under it. While the machine refuses the phone, the app's reconnects fail and their waits grow; once it answers again,
 * a tap on the panel brings the pane back long before the next wait is out.
 *
 * The session's own shell cuts the link: it kills the machine's private sshd (the script's, beside the machine's home;
 * only the phone uses it) with every connection's processes, so each reconnect is refused and their waits grow, and
 * starts it again from its config, as the script does, a while later. Against a real ngterm machine, as
 * [SessionLinkDriver] says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class PaneLinkDroppedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aDroppedLinkShowsTheReconnectPanelAndATapOnItRetriesNow() =
        with(driver) {
            openANewSession(session)
            run(
                "d=\$(cd \"\$HOME/../sshd\" && pwd -P)\n" +
                    "sp=\$(cat \"\$d/sshd.pid\")\n" +
                    "for s in \$(command -v sshd) /usr/sbin/sshd /usr/local/sbin/sshd /usr/bin/sshd; do " +
                    "[ -x \"\$s\" ] && break; done\n" +
                    "(sleep $CUT_DELAY_S\n" +
                    "kill -9 \$(for c in \$(pgrep -P \"\$sp\"); do pgrep -P \"\$c\"; echo \"\$c\"; done) \"\$sp\"\n" +
                    "sleep $CUT_FOR_S\n" +
                    "env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin \"\$s\" -D -f \"\$d/sshd_config\" -E \"\$d/sshd.log\" " +
                    "</dev/null >/dev/null 2>&1 &) &\n" +
                    "echo cut-armed\n",
            )
            awaitTerminal("cut-armed")
            val armed = System.currentTimeMillis()
            val lost = text(R.string.session_notice_lost_title, MACHINE)
            awaitText(lost)
            awaitText(text(R.string.session_notice_lost_hint))
            val reason = text(R.string.session_notice_lost_reason, "")
            val withReason =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(reason, substring = true)) > 0 }
                }.isSuccess
            screenshot("link-lost")
            assertTrue("the panel gives no ssh reason", withReason)
            assertTrue("the last screen went under the panel:\n${terminalText()}", "cut-armed" in terminalText())

            // past the cut: the app's next own retry is far off, so only the tap brings the pane back soon
            Thread.sleep((armed + (CUT_DELAY_S + CUT_FOR_S + 2) * 1_000L - System.currentTimeMillis()).coerceAtLeast(0))
            assertTrue("the pane came back on its own before the tap", nodes(hasText(lost)) > 0)
            screenshot("link-lost-waiting")
            compose.onAllNodesWithText(lost)[0].performClick()
            screenshot("link-tapped")
            val attaching = hasText(text(R.string.session_attaching_title))
            val back =
                runCatching {
                    compose.waitUntil(RETRY_NOW_WAIT_MS) {
                        nodes(hasText(lost)) == 0 && nodes(attaching) == 0 && "cut-armed" in terminalText()
                    }
                }.isSuccess
            assertTrue("a tap on the panel did not bring the pane back within ${RETRY_NOW_WAIT_MS}ms", back)
            val terminal = hasContentDescription(text(R.string.terminal_description))
            compose.onNode(terminal, useUnmergedTree = true).performClick()
            run("echo back-\$((40 + 2))\n")
            awaitTerminal("back-42")
            screenshot("link-back")
        }

    private companion object {
        /** Past the time the phone takes to show that the script is armed. */
        const val CUT_DELAY_S = 3

        /** Long enough that the refused reconnects' waits (1, 2, 4, 8, 16 s) grow to 30 s. */
        const val CUT_FOR_S = 40

        /** Well inside the about 20 s left of the app's own 30 s wait when the test taps. */
        const val RETRY_NOW_WAIT_MS = 12_000L
    }
}
