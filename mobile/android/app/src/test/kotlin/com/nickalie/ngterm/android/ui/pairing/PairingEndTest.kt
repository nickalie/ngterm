package com.nickalie.ngterm.android.ui.pairing

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.PairingOutcome
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.ParameterizedRobolectricTestRunner.Parameters
import org.robolectric.annotation.Config

private const val OFFERED = "SHA256:q0Gm4d1Xb7pKc2yT9wVZ5eRj8sHnLfA3uMiO6tYvB1E"

/** Each way a pairing ends without a new machine: what it says, and what its first button does. */
@RunWith(ParameterizedRobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h1400dp")
class PairingEndTest(
    private val outcome: PairingOutcome,
    private val says: String,
    private val button: String,
) {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun itSaysWhyAndOffersTheNextStep() {
        val offer = PairingOffer("build-01.lan", 22u, "nick", listOf(OFFERED), confirms = true)
        val done = mutableListOf<String>()
        val actions =
            PairingActions(
                onRetry = { done += RETRY },
                onRestart = { done += NEW_CODE },
                onClose = { done += CLOSE },
            )
        compose.setContent { NgtermTheme { PairingEnd(PairingStage.Ended(offer, outcome), actions) } }
        compose.onNodeWithText(says, substring = true).assertIsDisplayed()
        compose.onNodeWithText(button).performClick()
        assertEquals(listOf(button), done)
    }

    companion object {
        private const val RETRY = "Retry"
        private const val NEW_CODE = "Use another code"
        private const val CLOSE = "Done"

        @JvmStatic
        @Parameters(name = "{1}")
        fun endings(): List<Array<Any>> =
            listOf(
                arrayOf(PairingOutcome.Duplicate("build-01"), "You already have build-01", CLOSE),
                arrayOf(PairingOutcome.NotACode, "That is not an ngterm pairing code", NEW_CODE),
                arrayOf(PairingOutcome.CodeRefused, "build-01.lan doesn't take this code", NEW_CODE),
                arrayOf(
                    PairingOutcome.NotConfirmed,
                    "This device wasn't confirmed on build-01.lan. Make a new code there.",
                    NEW_CODE,
                ),
                arrayOf(PairingOutcome.KeyRefused, "doesn't accept this device's key", RETRY),
                arrayOf(PairingOutcome.HostKeyNotInCode(OFFERED), "a host key that the code doesn't name", NEW_CODE),
                arrayOf(PairingOutcome.HostKeyChanged(OFFERED), "a different host key", NEW_CODE),
                arrayOf(PairingOutcome.HostKeyNotTrusted, "You didn't trust the host key", RETRY),
                arrayOf(PairingOutcome.Unreachable("no route"), "couldn't be reached. No route. Check", RETRY),
                arrayOf(PairingOutcome.Failed("out of disk"), "The pairing stopped. Out of disk.", RETRY),
            )
    }
}
