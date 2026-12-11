package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A pane another device drives is covered with "Another device is driving this pane": a tap on the cover's words, not
 * only on its Take control button, takes control, and the pane then takes what the phone types.
 *
 * The machine splits the session, so it drives the new pane; the phone shows it behind its tab. Against a real ngterm
 * machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class LeadCoverTapE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aTapOnTheFollowerCoverTakesControl() =
        with(driver) {
            openANewSession(session)
            run("ngtermctl session split on --target \"\$NGTERM_SESSION_ID\" >/dev/null\necho split-made\nsleep 300\n")
            awaitTerminal("split-made")
            val splitTab = hasContentDescription(text(R.string.session_pane, 2, 2), substring = true)
            compose.waitUntil(CONNECT_WAIT_MS) { nodes(splitTab) > 0 }
            compose.onNode(splitTab).performClick()
            val driving = text(R.string.session_follower_title)
            awaitText(driving)
            screenshot("lead-cover-follower")

            compose.onAllNodesWithText(driving)[0].performClick()
            val taking = text(R.string.session_taking_title)
            var sawTaking = false
            val taken =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        if (nodes(hasText(taking)) > 0) sawTaking = true
                        nodes(hasText(driving)) == 0 && nodes(hasText(taking)) == 0
                    }
                }.isSuccess
            assertTrue("a tap on the cover's words did not take control", taken)
            android.util.Log.i("QaE2e", "Taking control seen while the lead was claimed: $sawTaking")
            compose.onNode(hasContentDescription(text(R.string.terminal_description))).performClick()
            run("echo led-\$((40 + 2))\n")
            awaitTerminal("led-42")
            screenshot("lead-cover-taken")
        }
}
