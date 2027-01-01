package com.nickalie.ngterm.android.e2e

import android.Manifest
import android.content.pm.PackageManager
import android.util.Base64
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.R

private const val STEP_WAIT_MS = 60_000L
private const val ASK_WAIT_MS = 5_000L

/** What `scripts/test-android-e2e.sh` passes as the instrumentation argument [name], empty without it. */
internal fun scriptArgument(name: String): String = InstrumentationRegistry.getArguments().getString(name).orEmpty()

/** The private key that the script's machines take. */
internal fun clientKey(): String = String(Base64.decode(scriptArgument("e2eKey"), Base64.DEFAULT))

/** From the first screen of a fresh install to the Machines home, with the script's key imported. */
internal fun AndroidComposeTestRule<*, MainActivity>.signIn() {
    awaitShown(R.string.welcome_import)
    press(R.string.welcome_import)
    onNodeWithText(activity.getString(R.string.import_key_label)).performTextInput(clientKey())
    press(R.string.import_action)
    awaitShown(R.string.key_done)
    press(R.string.key_done)
    awaitShown(R.string.machines_add)
}

/** Adds the machine [label] at [port] of the script's host, and trusts its host key. */
internal fun AndroidComposeTestRule<*, MainActivity>.addMachine(
    label: String,
    port: String = scriptArgument("e2ePort"),
) {
    saveMachine(label, port)
    awaitShown(R.string.hostkey_trust)
    press(R.string.hostkey_trust)
    awaitShown(label)
}

/** Fills the form of a new machine [label] at [port] of the script's host, and saves it. */
internal fun AndroidComposeTestRule<*, MainActivity>.saveMachine(
    label: String,
    port: String,
) {
    openMachineForm()
    onNodeWithText(activity.getString(R.string.form_label)).performTextInput(label)
    onNodeWithText(activity.getString(R.string.form_host)).performTextInput(scriptArgument("e2eHost"))
    onNodeWithText(activity.getString(R.string.form_port)).performTextReplacement(port)
    onNodeWithText(activity.getString(R.string.form_user)).performTextInput(scriptArgument("e2eUser"))
    press(R.string.form_save)
}

/** From the Machines home: a new session [name] on [machine], on the screen. */
internal fun AndroidComposeTestRule<*, MainActivity>.openANewSession(
    machine: String,
    name: String,
) {
    openMachineCard(machine)
    startSession(name)
}

/** From the list of a machine's sessions: a new session [name], on the screen. */
internal fun AndroidComposeTestRule<*, MainActivity>.startSession(name: String) {
    awaitShown(R.string.machine_sessions_new)
    // a long press names it
    onAllNodesWithText(activity.getString(R.string.machine_sessions_new))[0].performTouchInput { longClick() }
    awaitShown(R.string.new_session_create)
    onNodeWithText(activity.getString(R.string.new_session_name)).performTextInput(name)
    press(R.string.new_session_create)
    awaitTerminalShown()
    notNowToNotifications()
}

/** The first attach asks for notifications (Android 13 and later): Not now, as one may answer. */
internal fun AndroidComposeTestRule<*, MainActivity>.notNowToNotifications() {
    val granted = activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
    if (granted == PackageManager.PERMISSION_GRANTED) return
    val asked = runCatching { awaitShown(R.string.notifications_ask_title, ASK_WAIT_MS) }.isSuccess
    if (asked) press(R.string.notifications_ask_later)
}

/**
 * Presses the button [label] by its action. The soft keyboard slides in after a text goes into a field, and out when
 * the field goes: it moves the button away from a touch at that moment.
 */
internal fun AndroidComposeTestRule<*, MainActivity>.press(label: Int) {
    // the action of a disabled button runs too
    onNodeWithText(activity.getString(label)).assertIsEnabled().performSemanticsAction(SemanticsActions.OnClick)
}

private fun AndroidComposeTestRule<*, MainActivity>.awaitShown(
    label: Int,
    timeoutMs: Long = STEP_WAIT_MS,
) = awaitShown(activity.getString(label), timeoutMs)

private fun AndroidComposeTestRule<*, MainActivity>.awaitShown(
    text: String,
    timeoutMs: Long = STEP_WAIT_MS,
) = waitUntil("\"$text\" is on the screen", timeoutMs) { onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty() }
