package com.nickalie.ngterm.android.ui.sessions

import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.nickalie.ngterm.android.TestGraph
import com.nickalie.ngterm.android.awaitStore
import com.nickalie.ngterm.android.awaitText
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.CatalogState
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.RemoteProgress
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import java.time.Duration

private const val MINUTE = 60_000L

/** What a machine's list shows of its sessions' last change and of their work. */
@RunWith(RobolectricTestRunner::class)
class RecentFilterTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private lateinit var test: TestGraph

    @Before
    fun setUp() {
        test = TestGraph(dir.root)
        test.seedMachine(testMachine(keyId = test.seedKey().id))
    }

    @After
    fun tearDown() = test.close()

    private fun open(vararg sessions: com.nickalie.ngterm.core.ffi.RemoteSession) {
        test.core.sessions["m1"] = sessions.toMutableList()
        test.connections.connect(testMachine().toCore())
        compose.setContent {
            NgtermTheme { SessionsRoute(test.graph, "m1", onBack = {}, onReviewHostKey = {}, onOpenSession = {}) }
        }
        compose.awaitText(sessions.first().name)
    }

    private fun choose(
        now: String,
        next: String,
    ) {
        compose.onNodeWithText(now).performClick()
        compose.awaitText(next)
        compose.onNodeWithText(next).performClick()
    }

    private fun gone(
        text: String,
        substring: Boolean = false,
    ) = compose.awaitStore {
        compose
            .onAllNodes(
                androidx.compose.ui.test
                    .hasText(text, substring),
            ).fetchSemanticsNodes()
            .isEmpty()
    }

    @Test
    fun theRecentListHoldsTheBusyAndTheLatelyChanged() {
        open(
            fakeSession("s1", name = "changed").copy(statusSinceMs = test.wallClock - 10 * MINUTE),
            fakeSession("s2", name = "quiet").copy(statusSinceMs = test.wallClock - 90 * MINUTE),
            fakeSession("s3", name = "busy").copy(status = "active", statusSinceMs = test.wallClock - 90 * MINUTE),
        )
        choose("All sessions", "Last 15 minutes")
        gone("quiet")
        compose.onNodeWithText("changed").assertExists()
        compose.onNodeWithText("busy").assertExists()
        choose("Last 15 minutes", "Last 5 minutes")
        gone("changed")
        compose.onNodeWithText("busy").assertExists()
    }

    @Test
    fun aListWithNothingRecentSaysSoAndShowsAllAgain() {
        open(fakeSession("s1", name = "quiet").copy(statusSinceMs = test.wallClock - 90 * MINUTE, statusTimed = true))
        choose("All sessions", "Last hour")
        compose.awaitText("No session is busy, waits for you or changed in this time: Last hour.")
        compose.onNodeWithText("All sessions").performClick()
        compose.awaitText("quiet")
    }

    @Test
    fun aMachineThatTimesItsStatusesIsNotSaidToKeepNoTimesWhenNoSessionHadOne() {
        open(fakeSession("s1", name = "quiet").copy(statusTimed = true))
        choose("All sessions", "Last hour")
        compose.awaitText("No session is busy, waits for you or changed in this time: Last hour.")
        gone("This machine doesn't say when its sessions changed.", substring = true)
    }

    @Test
    fun aMachineThatHasNotToldIsNotSaidToKeepNoTimes() {
        val quiet = fakeSession("s1", name = "quiet")
        open(quiet)
        test.core.emit(MobileEvent.Catalog("m1", CatalogState.Disconnected("the machine did not answer in time")))
        choose("All sessions", "Last hour")
        compose.awaitText("No session is busy, waits for you or changed in this time: Last hour.")
        test.core.emit(MobileEvent.Tree("m1", listOf(quiet.copy(statusTimed = false)), null))
        compose.awaitText("This machine doesn't say when its sessions changed.", substring = true)
    }

    @Test
    fun aMachineWithNoChangeTimesSaysSo() {
        open(fakeSession("s1", name = "quiet").copy(statusTimed = false))
        choose("All sessions", "Last hour")
        compose.awaitText("This machine doesn't say when its sessions changed.", substring = true)
    }

    @Test
    fun anAttachedSessionShowsItsProgressUntilItsProgramClearsIt() {
        open(fakeSession("s1", name = "build"))

        fun progress(value: RemoteProgress?) = test.core.emit(MobileEvent.PaneProgress("m1", "s1", "P1", value))
        compose.runOnIdle { kotlinx.coroutines.runBlocking { test.connections.attach("m1", "s1") } }
        progress(RemoteProgress("set", 40u))
        compose.awaitStore { described("40% done") }
        progress(RemoteProgress("error", null))
        compose.awaitStore { described("Stopped with an error") }
        progress(RemoteProgress("pause", 70u))
        compose.awaitStore { described("Paused") }
        progress(null)
        compose.awaitStore { !described("Paused") }
    }

    private fun described(text: String) =
        compose.onAllNodes(hasContentDescription(text), useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    @Test
    fun aSessionLeavesTheRecentListAsTimePasses() {
        open(
            fakeSession("s1", name = "changed").copy(statusSinceMs = test.wallClock - 4 * MINUTE),
            fakeSession("s2", name = "busy").copy(status = "active", statusSinceMs = test.wallClock - 90 * MINUTE),
            fakeSession("s3", name = "quiet").copy(statusSinceMs = test.wallClock - 90 * MINUTE),
        )
        choose("All sessions", "Last 5 minutes")
        gone("quiet")
        test.wallClock += 2 * MINUTE
        compose.onNodeWithText("changed").assertExists()
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(31))
        gone("changed")
        compose.onNodeWithText("busy").assertExists()
    }
}
