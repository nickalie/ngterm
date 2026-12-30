package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A machine whose user declines the phone adds nothing: the page says that nobody confirmed the phone, the same code
 * is refused after that, and no machine is in the app's list.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class PairingRefusedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aDeclinedPhoneAddsNoMachineAndItsCodeIsUsed() =
        with(driver) {
            makeAKey()
            openThePairing()
            callTheDesk().use { desk ->
                val said = desk.getInputStream().bufferedReader()
                val code = said.readLine()
                pasteTheCode(code)
                trustTheHostKey()
                awaitTheDigits()
                // other digits than the phone's: the user at the machine declines
                desk.getOutputStream().write("$OTHER_DIGITS\n".toByteArray())
                val answer = said.readLine()
                assertTrue("the machine said: $answer", answer.startsWith("declined"))
                awaitText(text(R.string.pair_not_confirmed_body, HOST))
                screenshot("pair-declined")

                compose.onNodeWithText(text(R.string.pair_another)).performScrollTo().performClick()
                awaitText(text(R.string.pair_paste))
                pasteTheCode(code)
                trustTheHostKey()
            }
            awaitText(text(R.string.pair_refused_body, HOST))
            screenshot("pair-used-code")
            compose.onNodeWithText(text(R.string.pair_another)).performScrollTo().performClick()
            compose.onNodeWithContentDescription(text(R.string.form_close)).performClick()
            awaitText(text(R.string.machines_empty_title))
        }

    private companion object {
        const val HOST = "127.0.0.1"
        const val OTHER_DIGITS = "declined"
    }
}
