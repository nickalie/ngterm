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
 * A machine's list shows the sessions this phone attached first, then the machine's top-level sessions (those in no
 * workspace) under "Top-level sessions", then the rest under "On MACHINE".
 *
 * The session's shell makes a top-level session and one in a workspace. Against a real ngterm machine, as
 * [SessionLinkDriver] says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class SessionsTopLevelE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun theMachinesListShowsAttachedThenTopLevelThenTheRest() =
        with(driver) {
            openANewSession(session)
            val top = "$session-top"
            val inWorkspace = "$session-ws"
            run(
                "ngtermctl session new --no-select --workspace-name $session-space --create-workspace " +
                    "--name $inWorkspace >/dev/null\n" +
                    "ngtermctl session new --no-select --workspace root --name $top >/dev/null\n" +
                    "echo sessions-made\n",
            )
            awaitTerminal("sessions-made")
            compose.onAllNodes(hasContentDescription(text(R.string.action_back)))[0].performClick()
            awaitText(text(R.string.nav_machines))
            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(MACHINE)
            compose.onAllNodesWithText(MACHINE)[0].performClick()
            val order =
                listOf(
                    text(R.string.machine_sessions_attached),
                    session,
                    text(R.string.machine_sessions_top_level),
                    top,
                    text(R.string.machine_sessions_others, MACHINE),
                    inWorkspace,
                )
            compose.waitUntil(CONNECT_WAIT_MS) { order.all { nodes(hasText(it)) > 0 } }
            screenshot("top-level-list")
            val tops =
                order.map { label ->
                    compose
                        .onAllNodes(hasText(label))[0]
                        .fetchSemanticsNode()
                        .boundsInRoot.top
                }
            assertTrue("the list's order is not $order: $tops", tops.zipWithNext().all { (a, b) -> a < b })
        }
}
