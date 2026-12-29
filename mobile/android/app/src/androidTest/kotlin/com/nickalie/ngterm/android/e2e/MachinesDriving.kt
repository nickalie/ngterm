package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.R

private const val PAGE_WAIT_MS = 10_000L

/** Opens the form for a machine's details from the Machines home, past the pairing page, as with no code at hand. */
internal fun AndroidComposeTestRule<*, MainActivity>.openMachineForm() {
    val byHand = activity.getString(R.string.pair_manual)
    onAllNodesWithText(activity.getString(R.string.machines_add))[0].performClick()
    waitUntil(PAGE_WAIT_MS) { onAllNodesWithText(byHand).fetchSemanticsNodes().isNotEmpty() }
    onNodeWithText(byHand).performScrollTo().performClick()
}

/** Opens the machine [name] by its card; a session of it that needs the user names it too, over the cards. */
internal fun AndroidComposeTestRule<*, MainActivity>.openMachineCard(name: String) {
    onAllNodesWithText(name).onLast().performClick()
}
