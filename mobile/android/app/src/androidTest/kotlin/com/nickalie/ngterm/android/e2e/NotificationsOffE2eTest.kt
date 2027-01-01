package com.nickalie.ngterm.android.e2e

import android.app.NotificationManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.util.Log
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.NgtermApplication
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.AlertKind
import com.nickalie.ngterm.android.platform.LINK_NOTIFICATION_ID
import com.nickalie.ngterm.core.ffi.MobileEvent
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import org.junit.rules.RuleChain
import org.junit.rules.TestWatcher
import org.junit.runner.Description
import org.junit.runner.RunWith
import java.io.File
import java.util.Collections

/**
 * Every notification switch turned off in Settings, end to end: the session's agent asks a question (its sheet, while
 * the session is on screen), the app goes to the background, and there the agent sets its status to waiting, sends a
 * notification and sets its status to finished. The test sees both statuses reach the app with the session out of
 * sight, and the notification reach it, and then that none of them posts: the attached session's quiet notification,
 * which Android needs to keep the connection, is the only one up. The update notice that the start's check may have
 * posted (this build is older than GitHub's newest release) goes down with App updates and does not come back. Then
 * Questions is turned on again, and the question that still waits posts.
 *
 * The machine is the private `ngterm-headless` behind the private `sshd` that `scripts/test-android-e2e.sh` starts;
 * without the script's arguments the test is skipped. No live ngterm.
 */
@RunWith(AndroidJUnit4::class)
@SdkSuppress(minSdkVersion = Build.VERSION_CODES.TIRAMISU)
class NotificationsOffE2eTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val arguments = InstrumentationRegistry.getArguments()
    private val compose = createAndroidComposeRule<MainActivity>()
    private val context get() = instrumentation.targetContext

    private val stack =
        object : ExternalResource() {
            override fun before() {
                assumeTrue(
                    "no machine: run it through scripts/test-android-e2e.sh",
                    listOf(HOST, PORT, USER, KEY).all { !arguments.getString(it).isNullOrBlank() },
                )
            }
        }

    /** A fresh install (no key, no machine, no pin) that may post notifications, set before the activity starts. */
    private val freshInstall =
        object : ExternalResource() {
            override fun before() {
                File(context.filesDir, "datastore").deleteRecursively()
                File(context.noBackupFilesDir, "keys").deleteRecursively()
                shell("pm grant ${context.packageName} android.permission.POST_NOTIFICATIONS")
                manager().cancelAll()
            }
        }

    private val evidence =
        object : TestWatcher() {
            override fun failed(
                e: Throwable?,
                description: Description,
            ) {
                screenshot("failed")
                Log.e(TAG, "terminal at the failure:\n${terminalText()}")
                Log.e(TAG, "notifications up: ${runCatching { alertsUp() }.getOrNull()}")
            }
        }

    @get:Rule
    val rules: RuleChain =
        RuleChain
            .outerRule(stack)
            .around(freshInstall)
            .around(compose)
            .around(evidence)

    @Test
    fun withEverySwitchOffNothingButTheAttachedSessionsNotificationPosts() {
        compose.signIn()
        compose.addMachine(MACHINE)
        turnEverySwitchOff()
        compose.openANewSession(MACHINE, SESSION)
        val came = Collections.synchronizedSet(mutableSetOf<String>())
        val asks = graph().asks
        graph().connections.listen { event ->
            STATUSES[(event as? MobileEvent.SessionStatus)?.status?.status]?.let { status ->
                // on screen, the status is taken down before any switch is read: then it tests nothing
                came += if (asks.onScreen.value == null) status else ON_SCREEN
            }
            if (event is MobileEvent.Notify) came += "notice"
        }

        // the agent's three signals, a moment after the app goes to the background
        compose.awaitPrompt()
        compose.runOnTheMachine(SIGNALS)

        // the question opens on screen, as its sheet; then the app goes to the background, where it would post
        compose.waitUntil(CONNECT_WAIT_MS) { asks.open.value.isNotEmpty() }
        shell("input keyevent KEYCODE_HOME")
        // the test rule's clock moves only when the test waits for it: then the app sees it left the screen
        compose.waitUntil(CONNECT_WAIT_MS) { asks.onScreen.value == null }
        compose.waitUntil(CONNECT_WAIT_MS) {
            ON_SCREEN in came ||
                came.containsAll(listOf("waiting", "finished", "notice"))
        }
        assertFalse("the status came while its session was on screen", ON_SCREEN in came)
        // a post that a switch let through would land a moment after its event
        Thread.sleep(SETTLE_MS)
        compose.waitForIdle()
        Log.i(TAG, "notifications up in the background: ${manager().activeNotifications.map { it.tag }}")
        assertEquals("notifications up with every switch off", emptyList<String>(), alertsUp())
        assertTrue("the attached session's notification is down", LINK_NOTIFICATION_ID in manager().activeIds())

        runBlocking { graph().notificationPrefs.set(AlertKind.Questions, true) }
        compose.waitUntil(CONNECT_WAIT_MS) { alertsUp().any { it.startsWith("ask:") } }
        screenshot("question-on")
    }

    private fun turnEverySwitchOff() {
        compose.onNodeWithText(text(R.string.nav_settings)).performClick()
        for (label in SWITCHES) {
            val row = hasText(text(label)) and SemanticsMatcher.keyIsDefined(TOGGLE)
            compose.onNode(row).performScrollTo().performClick()
            compose.waitUntil(CONNECT_WAIT_MS) {
                compose
                    .onNode(row)
                    .fetchSemanticsNode()
                    .config[TOGGLE] == ToggleableState.Off
            }
        }
        screenshot("all-off")
        compose.onNodeWithText(text(R.string.nav_machines)).performClick()
    }

    private fun graph() = (context.applicationContext as NgtermApplication).graph

    private fun manager() = context.getSystemService(NotificationManager::class.java)

    private fun NotificationManager.activeIds() = activeNotifications.map { it.id }

    // the tags of the notifications up that a switch controls: the agents', the machines' and the update notice
    private fun alertsUp(): List<String> =
        manager().activeNotifications.mapNotNull { it.tag }.filter { tag -> ALERT_TAGS.any { tag.startsWith(it) } }

    private fun terminalText(): String = compose.terminalText()

    private fun text(id: Int): String = context.getString(id)

    private fun screenshot(name: String) {
        shell("screencap -p $EVIDENCE_DIR/notifications-off-$name.png")
    }

    private fun shell(command: String): String =
        ParcelFileDescriptor
            .AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand(command))
            .bufferedReader()
            .use { it.readText() }

    private companion object {
        const val TAG = "QaE2e"

        /** The instrumentation arguments the script passes: the host, the machine's port, the user and key. */
        const val HOST = "e2eHost"
        const val PORT = "e2ePort"
        const val USER = "e2eUser"
        const val KEY = "e2eKey"

        const val MACHINE = "qa-quiet"
        const val SESSION = "qa-quiet-work"

        /**
         * Runs in the session's shell, and names its session, as the origin's active one is another. Jobs of its own
         * send waiting, a notification and finished once the app is in the background. The question comes at once.
         */
        const val SIGNALS =
            "t=\$NGTERM_SESSION_ID\n" +
                "(sleep 10; ngtermctl session status blocked --target \"\$t\"; " +
                "ngtermctl notify qaoff --target \"\$t\") &\n" +
                "(sleep 13; ngtermctl session status completed --target \"\$t\") &\n" +
                "ngtermctl ask open QaOff --button yes --button no --target \"\$t\"\n"

        /** The agent statuses that would post, by what the test records for each. */
        val STATUSES = mapOf("blocked" to "waiting", "completed" to "finished")

        val SWITCHES =
            listOf(
                R.string.settings_alert_questions,
                R.string.settings_alert_waiting,
                R.string.settings_alert_done,
                R.string.settings_alert_notices,
                R.string.settings_alert_errors,
                R.string.settings_alert_updates,
            )

        val TOGGLE = SemanticsProperties.ToggleableState

        const val ON_SCREEN = "status on screen"

        val ALERT_TAGS = listOf("ask:", "status:", "notice:", "lost:", "update")

        const val EVIDENCE_DIR = "/data/local/tmp/ngterm-e2e"
        const val CONNECT_WAIT_MS = 60_000L

        const val SETTLE_MS = 2_000L
    }
}
