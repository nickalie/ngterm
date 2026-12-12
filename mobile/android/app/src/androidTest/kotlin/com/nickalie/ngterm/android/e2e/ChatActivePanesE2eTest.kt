package com.nickalie.ngterm.android.e2e

import android.os.SystemClock
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * In a split session, the chat of the pane that runs Claude Code shows it working (the foot's "Claude Code is working"
 * with Stop) while the session's status lists that pane among its active panes, though the status itself names the
 * other pane, which turned active after it.
 *
 * The session's shell splits the session and starts the mobile e2e's stand-in Claude Code (`e2e-claude`) in its main
 * pane; a while later the machine sets the main pane active, then the split pane. Against a real ngterm machine, as
 * [SessionLinkDriver] says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class ChatActivePanesE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aSplitChatPaneWorksWhileTheActivePanesListItThoughTheStatusNamesTheOther() =
        with(driver) {
            openANewSession(session)
            val status = "ngtermctl session status active --target \"\$NGTERM_SESSION_ID\""
            run(
                "ngtermctl session split on --target \"\$NGTERM_SESSION_ID\" >/dev/null\n" +
                    "(sleep $ACTIVE_AFTER_S; $status --pane primary; sleep 1; $status --pane split) " +
                    ">/dev/null 2>&1 &\n" +
                    "exec e2e-claude\n",
            )
            val started = SystemClock.elapsedRealtime()
            compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasSetTextAction()) > 0 }
            awaitText(text(R.string.chat_empty_title))
            val working = text(R.string.chat_activity_working, text(R.string.chat_agent_claude))
            val stop = hasText(text(R.string.chat_stop)) and hasClickAction()
            if (SystemClock.elapsedRealtime() - started < (ACTIVE_AFTER_S - 2) * 1_000L) {
                assertTrue("the chat works before any pane is active", nodes(hasText(working, substring = true)) == 0)
            }
            screenshot("active-panes-idle")
            val shown =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        nodes(hasText(working, substring = true)) > 0 && nodes(stop) > 0
                    }
                }.isSuccess
            assertTrue("the chat pane never showed working while the active panes listed it", shown)
            val splitNamed = started + (ACTIVE_AFTER_S + 1 + SPLIT_SETTLE_S) * 1_000L
            SystemClock.sleep((splitNamed - SystemClock.elapsedRealtime()).coerceAtLeast(0))
            screenshot("active-panes-working")
            assertTrue(
                "the chat pane stopped working once the status named the split pane",
                nodes(hasText(working, substring = true)) > 0 && nodes(stop) > 0,
            )
        }

    private companion object {
        /** Past the time the phone takes to show the agent's chat. */
        const val ACTIVE_AFTER_S = 25

        /** Past the time the split pane's status takes to reach the phone. */
        const val SPLIT_SETTLE_S = 5
    }
}
