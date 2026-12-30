package com.nickalie.ngterm.android.e2e

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.os.PersistableBundle
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertTrue

/** Opens the pairing page from the Machines home. */
internal fun SessionLinkDriver.openThePairing() {
    compose.onAllNodesWithText(text(R.string.machines_add))[0].performClick()
    awaitText(text(R.string.pair_paste))
}

/** Pastes [code] on the pairing page. */
internal fun SessionLinkDriver.pasteTheCode(code: String) {
    copy(code)
    compose.onNodeWithText(text(R.string.pair_paste)).performScrollTo().performClick()
}

/** Trusts the host key of the machine that the phone pairs with. */
internal fun SessionLinkDriver.trustTheHostKey() {
    awaitText(text(R.string.hostkey_trust))
    compose.onNodeWithText(text(R.string.hostkey_trust)).performClick()
}

/** The six digits that the page shows, once it does. */
internal fun SessionLinkDriver.awaitTheDigits(): String {
    val digits: SemanticsMatcher = hasContentDescription(text(R.string.pair_digits, "").trim(), substring = true)
    compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) { nodes(digits) > 0 }
    return compose
        .onNode(digits)
        .fetchSemanticsNode()
        .config[SemanticsProperties.ContentDescription]
        .first()
        .filter { it.isDigit() }
}

/** From the open pairing page: pairs by a code from the desk, whose user confirms the digits, and opens the machine. */
internal fun SessionLinkDriver.pairAtTheDesk() {
    callTheDesk().use { desk ->
        val said = desk.getInputStream().bufferedReader()
        pasteTheCode(said.readLine())
        trustTheHostKey()
        desk.getOutputStream().write("${awaitTheDigits()}\n".toByteArray())
        val answer = said.readLine()
        assertTrue("the machine said: $answer", answer.startsWith("added "))
    }
    awaitText(text(R.string.pair_open))
    screenshot("paired")
    compose.onNodeWithText(text(R.string.pair_open)).performClick()
}

private fun SessionLinkDriver.copy(code: String) =
    compose.runOnUiThread {
        val clip = ClipData.newPlainText("", code)
        clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
        compose.activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
    }
