package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.CatalogDriving.showsRow
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

/**
 * The steps the session search e2e tests share, on top of [SessionLinkDriver]: the family they make on the machine,
 * the search field, the companions' control and the destinations.
 */
internal object SessionSearchDriving {
    /** The companions the family has; [COMPANION_FOLDER], [CONTEXT] and [STATUS] each mark one of them. */
    const val COMPANIONS = 6

    /** A word of the status `ngtermctl session status active` gives a session, as its row shows it. */
    const val STATUS = "working"

    private const val THREE = 3

    val SessionLinkDriver.companions: List<String> get() = (1..COMPANIONS).map { "$session-c$it" }
    val SessionLinkDriver.others: List<String> get() = listOf("$session-o1", "$session-o2")

    /** The run's own words: the folder of the second companion and the context of the fourth. */
    val SessionLinkDriver.folder: String get() = "qafolder${session.substringAfterLast('-')}"
    val SessionLinkDriver.context: String get() = "qacontext${session.substringAfterLast('-')}"

    /**
     * Makes, in the open session's shell, its [COMPANIONS] companions (the second in [folder], the fourth with
     * [context], the fifth with the active status) and two sessions of their own, and waits until the shell is done.
     */
    fun SessionLinkDriver.makeTheFamily() {
        val (c1, c2, c3) = companions
        val (c4, c5, c6) = companions.drop(THREE)
        run(
            "set -e\np=\"\$NGTERM_SESSION_ID\"\nd=\"\$HOME/$folder/deep\"\nmkdir -p \"\$d\"\n" +
                "c() { ngtermctl session new --no-select --parent \"\$p\" \"\$@\"; }\n" +
                "c --name $c1 >/dev/null\n" +
                "c --name $c2 --cwd \"\$d\" >/dev/null\n" +
                "c --name $c3 >/dev/null\n" +
                "id=\$(c --name $c4)\nngtermctl session context $context --target \"\$id\"\n" +
                "id=\$(c --name $c5)\nngtermctl session status active --target \"\$id\"\n" +
                "c --name $c6 >/dev/null\n" +
                others.joinToString("") { "ngtermctl session new --no-select --name $it >/dev/null\n" } +
                "echo family-made\n",
        )
        awaitTerminal("family-made")
    }

    /** Types [text] into the empty search field. */
    fun SessionLinkDriver.search(text: String) {
        compose.onNode(hasSetTextAction()).performTextInput(text)
        compose.waitForIdle()
    }

    /** Taps the search field's Clear search. */
    fun SessionLinkDriver.clearTheField() {
        compose.onNode(hasContentDescription(text(R.string.search_clear))).performClick()
        compose.waitForIdle()
    }

    /** The row [name] of the screen's list, not of a tablet's sidebar, which lists the attached sessions apart. */
    private fun row(name: String): SemanticsMatcher = hasText(name) and hasAnyAncestor(hasScrollToNodeAction())

    fun SessionLinkDriver.awaitRow(name: String) {
        val shown = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { showsRow(row(name)) } }.isSuccess
        assertTrue("the list never showed $name", shown)
    }

    fun SessionLinkDriver.awaitNoRow(name: String) {
        val gone = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { !showsRow(row(name)) } }.isSuccess
        assertTrue("the list still shows $name", gone)
    }

    /** Waits until the list shows each of [shown] and none of [hidden]. */
    fun SessionLinkDriver.awaitList(
        shown: List<String>,
        hidden: List<String>,
    ) {
        shown.forEach { awaitRow(it) }
        hidden.forEach { awaitNoRow(it) }
    }

    /** Searches for [text], checks that the list holds [shown] and not [hidden], then clears the field. */
    fun SessionLinkDriver.searchFinds(
        text: String,
        shown: List<String>,
        hidden: List<String>,
        evidence: String,
    ) {
        search(text)
        awaitList(shown, hidden)
        screenshot(evidence)
        clearTheField()
        awaitRow(hidden.first())
    }

    /** "Hide the companions of [name]": the control of an expanded session. */
    fun SessionLinkDriver.hide(name: String): SemanticsMatcher =
        hasContentDescription(text(R.string.session_companions_hide, name))

    /** "Show the [count] companions of [name]": the control of a collapsed session. */
    fun SessionLinkDriver.show(
        name: String,
        count: Int,
    ): SemanticsMatcher = hasContentDescription(quantity(R.plurals.session_companions_show, count, count, name))

    /** "[count] companions", the row of a collapsed session. */
    fun SessionLinkDriver.counted(count: Int): SemanticsMatcher =
        hasText(quantity(R.plurals.session_companions, count, count))

    /** Waits until a row that [matcher] matches shows, scrolled into view. */
    fun SessionLinkDriver.awaitShown(matcher: SemanticsMatcher) {
        val shown = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { showsRow(matcher) } }.isSuccess
        assertTrue("the list never showed $matcher", shown)
    }

    /** Taps the companions' control that [matcher] matches. */
    fun SessionLinkDriver.tapTheControl(matcher: SemanticsMatcher) {
        awaitShown(matcher)
        compose.onNode(matcher).performClick()
        compose.waitForIdle()
    }

    /** The list offers no control over any session's companions. */
    fun SessionLinkDriver.assertNoControl(name: String) {
        assertEquals("a control over the companions of $name shows", 0, nodes(hide(name)))
        assertEquals("a control over the companions of $name shows", 0, nodes(show(name, COMPANIONS)))
    }

    /** Waits for the search's no-match state for [text] and taps its Clear search button. */
    fun SessionLinkDriver.noMatchThenClear(
        text: String,
        evidence: String,
    ) {
        search(text)
        awaitText(text(R.string.search_no_match_title, text))
        assertTrue("no body under ${text(R.string.search_no_match_title, text)}", nodes(hasText(noMatchBody)) > 0)
        screenshot(evidence)
        compose.onNode(hasText(text(R.string.search_clear)) and hasClickAction()).performClick()
        compose.waitForIdle()
    }

    private val SessionLinkDriver.noMatchBody: String get() = text(R.string.search_no_match_body)

    /**
     * Taps the Sessions destination and waits for its list of attached sessions: a tablet's destination keeps the last
     * open session in view, which Back closes.
     */
    fun SessionLinkDriver.toSessions() {
        compose.onNode(hasText(text(R.string.nav_sessions)) and isSelectable()).performClick()
        compose.waitForIdle()
        if (nodes(hasSetTextAction()) == 0) {
            compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        }
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasSetTextAction()) > 0 }
    }

    /** Taps the Machines destination and opens the machine, if the destination shows its card. */
    fun SessionLinkDriver.toTheMachine() {
        compose.onNode(hasText(text(R.string.nav_machines)) and isSelectable()).performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasSetTextAction()) > 0 || nodes(hasText(MACHINE)) > 0 }
        // a tablet's sidebar names the machine over its attached sessions too: the card is the one that takes a tap
        if (nodes(hasSetTextAction()) == 0) compose.onAllNodes(hasText(MACHINE) and hasClickAction())[0].performClick()
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasSetTextAction()) > 0 }
    }

    /** Opens (and so attaches) the row [name] of the machine's list, then goes back to the machine. */
    fun SessionLinkDriver.attach(name: String) {
        awaitRow(name)
        compose.onNode(row(name) and hasClickAction()).performClick()
        // the session view has no search field; its pane may sit under the origin's lead, with no terminal to read
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasSetTextAction()) == 0 && nodes(hasText(name)) > 0 }
        leaveTheSession()
    }

    /**
     * From the open session view to the machine's sessions list: a phone's session view hides the destinations behind
     * its Back, a tablet's keeps them in view.
     */
    fun SessionLinkDriver.leaveTheSession() {
        val back = hasContentDescription(text(R.string.action_back))
        if (nodes(back) > 0) compose.onNode(back).performClick()
        compose.waitForIdle()
        toTheMachine()
    }

    private fun quantity(
        id: Int,
        count: Int,
        vararg args: Any,
    ): String =
        InstrumentationRegistry
            .getInstrumentation()
            .targetContext.resources
            .getQuantityString(id, count, *args)
}
