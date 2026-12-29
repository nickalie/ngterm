package com.nickalie.ngterm.android.ui.sessions

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.TestGraph
import com.nickalie.ngterm.android.awaitText
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.NavLayout
import com.nickalie.ngterm.android.ui.NgtermApp
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.RemoteStatus
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.annotation.Config

private const val WAIT_MS = 10_000L

/**
 * Searching and collapsing the session lists as a user does, on the fake core: a machine's sessions and the Sessions
 * destination. The machine runs the screenshot's family: a parent with companions, one of them nested further, and two
 * sessions of their own. The fake core gives each status as the origin names it ("active"), not as the row shows it.
 */
@RunWith(AndroidJUnit4::class)
@Config(qualifiers = "w411dp-h891dp-mdpi")
class SessionSearchFlowTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private lateinit var test: TestGraph

    @Before
    fun setUp() {
        test = TestGraph(dir.root)
        test.core.sessions["m1"] =
            mutableListOf(
                fakeSession("s1", name = "fansee-wall-alpha").copy(status = "active"),
                fakeSession("s2", name = "fw-admin", parent = "s1"),
                fakeSession("s3", name = "fw-backend-go", parent = "s1").copy(cwd = "/srv/backend"),
                fakeSession("s4", name = "api-tests", parent = "s3"),
                fakeSession("s5", name = "docs-site").copy(status = "completed"),
                fakeSession("s6", name = "release-bot").copy(status = "blocked"),
            )
    }

    @After
    fun tearDown() = test.close()

    private fun openMachine() {
        val key = test.seedKey()
        test.seedMachine(testMachine(keyId = key.id))
        compose.setContent {
            NgtermTheme { NgtermApp(graph = test.graph, coreVersion = "1.2.3", layout = NavLayout.Bar) }
        }
        compose.waitUntil(WAIT_MS) { test.connections.trees.value["m1"] != null }
        compose.onAllNodesWithText("build-01").onLast().performClick()
        compose.awaitText("docs-site")
    }

    private fun shows(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()

    private fun gone(text: String) = compose.waitUntil(WAIT_MS) { !shows(text) }

    private fun search(text: String) {
        compose.onNode(hasSetTextAction()).performTextInput(text)
    }

    private fun clearSearch() = compose.onNodeWithContentDescription("Clear search").performClick()

    // each status word the rows show finds its session alone, case aside
    private fun findsByStatus() {
        val byWord = listOf("working" to "fansee-wall-alpha", "Waiting" to "release-bot", "DONE" to "docs-site")
        byWord.forEach { (word, name) ->
            search(word)
            compose.waitUntil(WAIT_MS) { shows(name) && byWord.none { (_, other) -> other != name && shows(other) } }
            clearSearch()
        }
    }

    @Test
    fun aSearchKeepsTheMatchesWithTheirParentsAndClearingItShowsEverySession() {
        openMachine()
        search("api")
        gone("docs-site")
        assertEquals(false, shows("fw-admin"))
        // the match's parents stay over it
        assertEquals(true, shows("fansee-wall-alpha") && shows("fw-backend-go") && shows("api-tests"))
        clearSearch()
        compose.awaitText("docs-site")
        assertEquals(true, shows("fw-admin"))
    }

    @Test
    fun theSearchReadsTheStatusAndTheFolder() {
        openMachine()
        search("done")
        gone("fansee-wall-alpha")
        assertEquals(true, shows("docs-site"))
        clearSearch()
        search("/srv")
        compose.awaitText("fw-backend-go")
        gone("docs-site")
    }

    @Test
    fun eachStatusWordTheRowShowsFindsItsSessionOnTheMachinesList() {
        openMachine()
        findsByStatus()
    }

    @Test
    fun eachStatusWordTheRowShowsFindsItsSessionUnderSessions() {
        openMachine()
        runBlocking {
            listOf("s1", "s5", "s6").forEach { test.connections.attach("m1", it) }
        }
        compose.onNode(hasText("Sessions") and isSelectable()).performClick()
        compose.awaitText("release-bot")
        listOf("s1" to "active", "s5" to "completed", "s6" to "blocked").forEach { (id, status) ->
            test.core.emit(
                MobileEvent.SessionStatus("m1", id, RemoteStatus(status, false, null, null, null, null), true),
            )
        }
        findsByStatus()
    }

    @Test
    fun aSearchThatFindsNothingSaysSoAndClearSearchBringsTheListBack() {
        openMachine()
        search("zzz")
        compose.awaitText("No sessions match “zzz”")
        compose.onNode(hasText("Clear search") and hasClickAction()).performClick()
        compose.awaitText("docs-site")
    }

    @Test
    fun collapsingASessionHidesItsCompanionsAndCountsThemUntilItIsExpanded() {
        openMachine()
        compose.onNodeWithContentDescription("Hide the companions of fansee-wall-alpha").performClick()
        gone("fw-admin")
        assertEquals(false, shows("api-tests"))
        compose.awaitText("3 companions")
        assertEquals(
            listOf(CollapsedSession("m1", "s1")),
            runBlocking {
                test.graph.sessionList.collapsed
                    .first()
            },
        )
        compose.onNodeWithContentDescription("Show the 3 companions of fansee-wall-alpha").performClick()
        compose.awaitText("api-tests")
        assertEquals(false, shows("3 companions"))
    }

    @Test
    fun aMatchInsideACollapsedSessionOpensItWhileTheSearchHolds() {
        openMachine()
        compose.onNodeWithContentDescription("Hide the companions of fansee-wall-alpha").performClick()
        gone("api-tests")
        search("api-tests")
        compose.awaitText("api-tests")
        // held open by the match: no control to close it again meanwhile
        assertEquals(
            false,
            compose
                .onAllNodes(hasContentDescription("Hide the companions of", substring = true))
                .fetchSemanticsNodes()
                .isNotEmpty(),
        )
        clearSearch()
        gone("api-tests")
        compose.awaitText("3 companions")
    }

    @Test
    fun theSessionsDestinationSearchesAndCollapsesTheAttachedSessions() {
        openMachine()
        runBlocking {
            listOf("s1", "s2", "s3", "s5").forEach { test.connections.attach("m1", it) }
        }
        compose.onNode(hasText("Sessions") and isSelectable()).performClick()
        compose.awaitText("docs-site")
        compose.onNodeWithContentDescription("Hide the companions of fansee-wall-alpha").performClick()
        gone("fw-admin")
        compose.awaitText("2 companions")
        // collapsed here, collapsed on the machine's list too
        assertEquals(
            listOf(CollapsedSession("m1", "s1")),
            runBlocking {
                test.graph.sessionList.collapsed
                    .first()
            },
        )
        search("backend")
        compose.awaitText("fw-backend-go")
        gone("docs-site")
        clearSearch()
        compose.awaitText("docs-site")
        search("nothing here")
        compose.awaitText("No sessions match “nothing here”")
        assertEquals(setOf("s1", "s2", "s3", "s5"), test.connections.attached.value["m1"])
    }
}
