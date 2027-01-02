package com.nickalie.ngterm.android.e2e

import android.app.Activity
import android.content.pm.ActivityInfo
import android.view.KeyEvent
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import com.nickalie.ngterm.android.e2e.CatalogDriving.awaitRow
import com.nickalie.ngterm.android.e2e.CatalogDriving.openTheMachine
import com.nickalie.ngterm.android.e2e.PictureDriving.PICTURE
import com.nickalie.ngterm.android.e2e.PictureDriving.awaitNoPicture
import com.nickalie.ngterm.android.e2e.PictureDriving.awaitPicture
import com.nickalie.ngterm.android.e2e.PictureDriving.awaitSpoken
import com.nickalie.ngterm.android.e2e.PictureDriving.terminal
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A PNG that `kitten icat` prints shows in its colors, and TalkBack counts it. It goes under a full screen program and
 * comes back after it, stays on its cells through a turn of the phone, and never shows in another session. The next
 * picture of the session shows when the phone comes back to it.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class ProgramImageE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPictureStaysOnItsCellsAndInItsSession() =
        with(driver) {
            openANewSession(session)
            run("$PICTURE >picture; cat picture; echo printed\n")
            awaitTerminal("printed")
            awaitPicture("the picture of icat")
            awaitSpoken("1 image on the screen")
            screenshot("program-image")

            run("printf '\\033[?1049h\\033[Hfull-screen'; read key; printf '\\033[?1049l'; echo left\n")
            awaitTerminal("full-screen")
            awaitNoPicture("the full screen program")
            awaitSpoken(null)
            InstrumentationRegistry.getInstrumentation().pressKey(KeyEvent.KEYCODE_ENTER)
            awaitTerminal("left")
            awaitPicture("after the full screen program")

            // the keyboard leaves landscape a few rows, so the picture is looked for after the turn back
            turn(ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE) { width, height -> width > height }
            turn(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT) { width, height -> width < height }
            awaitPicture("in portrait again")

            openTheMachine()
            startASession(linked)
            awaitNoPicture("another session")
            openTheMachine()
            awaitRow(session)
            compose.onNodeWithText(session).performClick()
            awaitTerminal("left")
            compose.onNode(terminal()).performClick()
            run("cat picture; echo again\n")
            awaitTerminal("again")
            awaitPicture("the next picture")
        }

    private fun SessionLinkDriver.turn(
        orientation: Int,
        turned: (Int, Int) -> Boolean,
    ) {
        var old: Activity? = null
        compose.activityRule.scenario.onActivity {
            old = it
            it.requestedOrientation = orientation
        }
        // each query waits for a frame of the window that shows, without a limit: one of the old window never comes
        compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) { resumed().any { it !== old } }
        compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
            val root = compose.onRoot().fetchSemanticsNode().size
            turned(root.width, root.height)
        }
    }

    private fun resumed(): Collection<Activity> {
        var activities: Collection<Activity> = emptyList()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            activities = ActivityLifecycleMonitorRegistry.getInstance().getActivitiesInStage(Stage.RESUMED)
        }
        return activities
    }
}
