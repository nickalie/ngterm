package com.nickalie.ngterm.android.e2e

import android.os.ParcelFileDescriptor
import android.util.Base64
import android.util.Log
import androidx.compose.ui.semantics.SemanticsActions.OnClick
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import org.junit.rules.RuleChain
import org.junit.rules.TestWatcher
import org.junit.runner.Description
import org.junit.runner.RunWith
import java.io.File

/**
 * Settings' Agent chat view, end to end, as a person turns it off and on again: a new session on an ngterm machine,
 * Claude Code started in its shell and a message sent from its chat. With the setting off, no session menu offers Chat
 * view (the session bar's More, a phone's attached list's row, the machine's session row), and the agent's pane shows
 * its terminal with no Show chat or Show terminal switch. With the setting on again, the item and the chat come back
 * with the message in it, and the session's More still turns chat view off for that session alone; that choice of the
 * session holds through the setting going off and on again. Each open of the session must show no Connecting or
 * Reconnecting sign. A phone closes the session to go to Settings, so this watch cannot see a link that drops and
 * comes back while the session is closed.
 *
 * The agent is the mobile e2e's stand-in Claude Code (`e2e-claude`), and the machine is the private `ngterm-headless`
 * behind the private `sshd` that `scripts/test-android-e2e.sh` starts; without the script's arguments the test is
 * skipped. No live ngterm, and no real agent.
 */
@RunWith(AndroidJUnit4::class)
class ChatViewSettingE2eTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val arguments = InstrumentationRegistry.getArguments()
    private val device = UiDevice.getInstance(instrumentation)
    private val compose = createAndroidComposeRule<MainActivity>()

    private val stack =
        object : ExternalResource() {
            override fun before() {
                assumeTrue(
                    "no machine: run it through scripts/test-android-e2e.sh",
                    listOf(HOST, PORT, USER, KEY).all { !arguments.getString(it).isNullOrBlank() },
                )
            }
        }

    /** A fresh install (no key, no machine, no setting), cleared before the activity starts. */
    private val freshInstall =
        object : ExternalResource() {
            override fun before() {
                val context = instrumentation.targetContext
                File(context.filesDir, "datastore").deleteRecursively()
                File(context.noBackupFilesDir, "keys").deleteRecursively()
            }
        }

    private val evidence =
        object : TestWatcher() {
            override fun failed(
                e: Throwable?,
                description: Description,
            ) {
                screenshot("failed")
                Log.e(TAG, "screen at the failure:\n${screenText()}")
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
    fun withTheSettingOffNoMenuOffersChatViewAndTheChatComesBackWhenItIsOn() {
        signIn()
        addMachine()
        openANewSession()
        startTheAgent()
        compose.onNode(composer()).performTextInput(MESSAGE)
        compose.onNode(hasContentDescription(text(R.string.chat_send))).performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasContentDescription(said(MESSAGE))) > 0 }
        barMenuReads(ToggleableState.On, shot = "menu-on")

        setAgentChat(ToggleableState.Off)
        openTheSessionFromTheAttachedList(rowItem = null)
        awaitWithNoReconnect { nodes(terminal()) > 0 && MESSAGE.squeezed() in terminalText().squeezed() }
        assertEquals("the pane shows a chat with the setting off:\n${screenText()}", 0, nodes(composer()))
        assertEquals("the bar has a view switch with the setting off", 0, viewSwitches())
        barMenuReads(null, shot = "menu-off")
        machineRowMenuReads(null)

        setAgentChat(ToggleableState.On)
        openTheSessionFromTheAttachedList(rowItem = ToggleableState.On)
        val on = System.currentTimeMillis()
        awaitWithNoReconnect { nodes(hasContentDescription(said(MESSAGE))) > 0 }
        Log.i(TAG, "the chat came back in ${System.currentTimeMillis() - on} ms")
        barMenuReads(ToggleableState.On)
        machineRowMenuReads(ToggleableState.On)

        // the session's own More turns chat view off for it alone, and the setting stays on
        openTheSessionFromTheAttachedList(rowItem = ToggleableState.On)
        compose.onAllNodes(more())[0].performClick()
        awaitText(text(R.string.session_chat_view))
        compose.onNodeWithText(text(R.string.session_chat_view)).performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(composer()) == 0 && nodes(terminal()) > 0 }
        barMenuReads(ToggleableState.Off, shot = "session-off")
        goTo(R.string.nav_settings)
        assertEquals(ToggleableState.On, toggle(R.string.settings_agent_chat))

        // the session's own choice holds through the setting going off and on again
        setAgentChat(ToggleableState.Off)
        setAgentChat(ToggleableState.On)
        openTheSessionFromTheAttachedList(rowItem = ToggleableState.Off)
        awaitWithNoReconnect { nodes(terminal()) > 0 }
        assertEquals("the session's own choice was lost:\n${screenText()}", 0, nodes(composer()))
        barMenuReads(ToggleableState.Off, shot = "session-off-again")
    }

    private fun signIn() {
        val key = String(Base64.decode(arguments.getString(KEY), Base64.DEFAULT))
        awaitText(text(R.string.welcome_import))
        compose.onNodeWithText(text(R.string.welcome_import)).performClick()
        compose.onNodeWithText(text(R.string.import_key_label)).performTextInput(key)
        // a touch while the soft keyboard opens lands on a layout that moves: the button's own click action
        compose.onNodeWithText(text(R.string.import_action)).performScrollTo().performSemanticsAction(OnClick)
        awaitText(text(R.string.key_done))
        compose.onNodeWithText(text(R.string.key_done)).performScrollTo().performClick()
        awaitText(text(R.string.machines_add))
    }

    private fun addMachine() {
        compose.onAllNodesWithText(text(R.string.machines_add))[0].performClick()
        compose.onNodeWithText(text(R.string.form_label)).performTextInput(MACHINE)
        compose.onNodeWithText(text(R.string.form_host)).performTextInput(arguments.getString(HOST).orEmpty())
        compose.onNodeWithText(text(R.string.form_port)).performTextReplacement(arguments.getString(PORT).orEmpty())
        compose.onNodeWithText(text(R.string.form_user)).performTextInput(arguments.getString(USER).orEmpty())
        compose.onNodeWithText(text(R.string.form_save)).performClick()
        awaitText(text(R.string.hostkey_trust))
        compose.onNodeWithText(text(R.string.hostkey_trust)).performClick()
        awaitText(MACHINE)
    }

    private fun openANewSession() {
        compose.onNodeWithText(MACHINE).performClick()
        awaitText(text(R.string.machine_sessions_new))
        compose.onAllNodesWithText(text(R.string.machine_sessions_new))[0].performTouchInput { longClick() }
        awaitText(text(R.string.new_session_create))
        compose.onNodeWithText(text(R.string.new_session_name)).performTextInput(SESSION)
        compose.onNodeWithText(text(R.string.new_session_create)).performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(terminal()) > 0 }
        // the first attach asks for notifications (Android 13 and later): Not now, as one may answer
        val title = hasText(text(R.string.notifications_ask_title))
        val asked = runCatching { compose.waitUntil(ASK_WAIT_MS) { nodes(title) > 0 } }.isSuccess
        if (asked) compose.onNodeWithText(text(R.string.notifications_ask_later)).performClick()
    }

    // Claude Code, started in the session's shell as a person starts it: the pane turns into its chat
    private fun startTheAgent() {
        // with no hardware keyboard, only a tap gives the terminal the focus that the typed keys need
        compose.onNode(terminal()).performClick()
        compose.waitForIdle()
        awaitShell()
        type(AGENT_COMMAND)
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(composer()) > 0 }
        awaitText(text(R.string.chat_empty_title))
    }

    // a phone's session bar has Back, to the attached list, which has the navigation; a tablet shows it beside
    private fun goTo(destination: Int) {
        val back = hasContentDescription(text(R.string.action_back))
        if (nodes(back) > 0) compose.onAllNodes(back)[0].performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(text(destination))) > 0 }
        compose.onAllNodesWithText(text(destination))[0].performClick()
    }

    private fun setAgentChat(state: ToggleableState) {
        goTo(R.string.nav_settings)
        awaitText(text(R.string.settings_agent_chat))
        val row = hasText(text(R.string.settings_agent_chat)) and SemanticsMatcher.keyIsDefined(TOGGLE)
        compose.onNode(row).performScrollTo()
        if (toggle(R.string.settings_agent_chat) != state) compose.onNode(row).performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { toggle(R.string.settings_agent_chat) == state }
        screenshot("setting-${state.name.lowercase()}")
    }

    // the shell may drop what is typed while it starts: a ping goes until the shell answers it
    private fun awaitShell() {
        val deadline = System.currentTimeMillis() + CONNECT_WAIT_MS
        while (READY !in terminalText()) {
            check(System.currentTimeMillis() < deadline) { "the shell never answered:\n${terminalText()}" }
            type(PING)
            runCatching { compose.waitUntil(PING_WAIT_MS) { READY in terminalText() } }
        }
    }

    private fun type(line: String) {
        shell("input text $line")
        shell("input keyevent KEYCODE_ENTER")
    }

    /**
     * Opens the session from the Sessions destination. Where it shows the attached list (a phone's; a tablet keeps the
     * open session beside its navigation), the row's More reads [rowItem] first (null: no Chat view item).
     */
    private fun openTheSessionFromTheAttachedList(rowItem: ToggleableState?) {
        goTo(R.string.nav_sessions)
        awaitText(SESSION)
        if (nodes(terminal()) == 0 && nodes(composer()) == 0) menuReads(rowItem, "the attached list's row")
        compose.onAllNodesWithText(SESSION)[0].performClick()
        awaitWithNoReconnect { nodes(terminal()) > 0 || nodes(composer()) > 0 }
    }

    // the session bar's More reads [state] (null: no Chat view item); the open menu is saved as the screenshot [shot]
    private fun barMenuReads(
        state: ToggleableState?,
        shot: String? = null,
    ) = menuReads(state, "the session bar", shot)

    // the one session More on screen, opened, asserted and closed
    private fun menuReads(
        state: ToggleableState?,
        where: String,
        shot: String? = null,
    ) {
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(more()) > 0 }
        assertEquals("the session Mores on screen at $where", 1, nodes(more()))
        compose.onNode(more()).performClick()
        awaitText(text(R.string.machine_sessions_end))
        assertEquals("the Chat view item of $where's More", state, chatViewItem())
        if (shot != null) screenshot(shot)
        device.pressBack()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(text(R.string.machine_sessions_end))) == 0 }
    }

    // waits for [done], and fails as soon as the open session shows a Connecting or Reconnecting sign
    private fun awaitWithNoReconnect(done: () -> Boolean) {
        compose.waitUntil(CONNECT_WAIT_MS) {
            assertEquals("the session reconnected:\n${screenText()}", 0, reconnectSigns())
            done()
        }
    }

    private fun reconnectSigns(): Int =
        nodes(hasText(text(R.string.status_connecting))) +
            nodes(hasText(text(R.string.session_reconnecting))) +
            nodes(hasText(text(R.string.session_reconnecting_title, MACHINE)))

    // the machine's session list: its row's More
    private fun machineRowMenuReads(state: ToggleableState?) {
        goTo(R.string.nav_machines)
        // a tablet's navigation also lists the machine, as a heading over its attached sessions: the card is the one
        // that opens
        val card = hasText(MACHINE) and hasClickAction()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(card) > 0 }
        compose.onAllNodes(card)[0].performClick()
        awaitText(text(R.string.machine_sessions_attached))
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(more()) > 0 }
        compose.onAllNodes(more())[0].performClick()
        awaitText(text(R.string.machine_sessions_end))
        assertEquals("the Chat view item of the machine's session row", state, chatViewItem())
        screenshot("machine-row-${state?.name?.lowercase() ?: "none"}")
        device.pressBack()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(text(R.string.machine_sessions_end))) == 0 }
    }

    private fun chatViewItem(): ToggleableState? {
        if (nodes(hasText(text(R.string.session_chat_view))) == 0) return null
        return compose
            .onNode(hasText(text(R.string.session_chat_view)) and SemanticsMatcher.keyIsDefined(TOGGLE))
            .fetchSemanticsNode()
            .config
            .getOrNull(TOGGLE)
    }

    private fun toggle(label: Int): ToggleableState? =
        compose
            .onNode(hasText(text(label)) and SemanticsMatcher.keyIsDefined(TOGGLE))
            .fetchSemanticsNode()
            .config
            .getOrNull(TOGGLE)

    private fun viewSwitches(): Int =
        nodes(hasContentDescription(text(R.string.session_show_chat))) +
            nodes(hasContentDescription(text(R.string.session_show_terminal)))

    private fun nodes(matcher: SemanticsMatcher): Int = compose.onAllNodes(matcher).fetchSemanticsNodes().size

    private fun composer(): SemanticsMatcher = hasSetTextAction()

    private fun more(): SemanticsMatcher = hasContentDescription(text(R.string.action_more, SESSION))

    private fun terminal(): SemanticsMatcher = hasContentDescription(text(R.string.terminal_description))

    // the row of a message the user sent, as TalkBack reads it
    private fun said(message: String): String = text(R.string.chat_you_said, message)

    private fun terminalText(): String =
        runCatching {
            compose
                .onAllNodes(terminal())
                .fetchSemanticsNodes()
                .mapNotNull { it.config.getOrNull(SemanticsProperties.Text) }
                .flatten()
                .joinToString("\n") { it.text }
        }.getOrDefault("")

    // with no white space, so a message reads the same however the agent wrapped it, in a word or between two
    private fun String.squeezed(): String = filterNot(Char::isWhitespace)

    // every text and spoken label on screen
    private fun screenText(): String =
        runCatching {
            compose
                .onAllNodes(
                    SemanticsMatcher("has text or a label") { node ->
                        node.config.contains(SemanticsProperties.Text) ||
                            node.config.contains(SemanticsProperties.ContentDescription)
                    },
                ).fetchSemanticsNodes()
                .flatMap { node ->
                    node.config
                        .getOrNull(SemanticsProperties.Text)
                        .orEmpty()
                        .map { it.text } +
                        node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty()
                }.joinToString("\n")
        }.getOrDefault("")

    private fun awaitText(text: String) = compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(text)) > 0 }

    private fun text(
        id: Int,
        vararg args: Any,
    ): String = instrumentation.targetContext.getString(id, *args)

    private fun screenshot(name: String) {
        shell("screencap -p $EVIDENCE_DIR/chat-view-setting-$name.png")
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

        const val MACHINE = "qa-chat-view"
        const val SESSION = "qa-chat-view-work"

        /** The stand-in Claude Code the script puts on the machine's PATH. */
        const val AGENT_COMMAND = "e2e-claude"

        /**
         * Typed until the shell prints [READY], which no part of the typed line holds, in any POSIX shell or fish. Part
         * of a line that the starting shell drops leaves no command that reads the next lines (as a bare `tr` does).
         */
        const val PING = "expr%s123400%s+%s567"
        const val READY = "123967"
        const val PING_WAIT_MS = 3_000L

        const val MESSAGE = "Read the build log and tell me what failed."

        val TOGGLE = SemanticsProperties.ToggleableState

        const val EVIDENCE_DIR = "/data/local/tmp/ngterm-e2e"
        const val CONNECT_WAIT_MS = 60_000L

        const val ASK_WAIT_MS = 5_000L
    }
}
