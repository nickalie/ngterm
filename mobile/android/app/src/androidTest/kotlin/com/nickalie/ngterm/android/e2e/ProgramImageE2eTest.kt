package com.nickalie.ngterm.android.e2e

import android.content.pm.ActivityInfo
import android.graphics.Bitmap
import android.view.KeyEvent
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.CatalogDriving.awaitRow
import com.nickalie.ngterm.android.e2e.CatalogDriving.openTheMachine
import org.junit.Assert.assertTrue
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

    private fun SessionLinkDriver.terminal() = hasContentDescription(text(R.string.terminal_description))

    private fun SessionLinkDriver.turn(
        orientation: Int,
        turned: (Int, Int) -> Boolean,
    ) {
        compose.activityRule.scenario.onActivity { it.requestedOrientation = orientation }
        compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
            val root = compose.onRoot().fetchSemanticsNode().size
            turned(root.width, root.height)
        }
    }

    /** Waits until TalkBack says [state] of the terminal, or nothing for `null`. */
    private fun SessionLinkDriver.awaitSpoken(state: String?) {
        var spoken: String? = null
        val reached =
            runCatching {
                compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
                    val terminal = compose.onNode(terminal()).fetchSemanticsNode()
                    spoken = terminal.config.getOrNull(SemanticsProperties.StateDescription)
                    spoken == state
                }
            }.isSuccess
        assertTrue("TalkBack says $spoken of the terminal, not $state", reached)
    }

    private fun SessionLinkDriver.awaitPicture(where: String) = awaitQuarters(where) { it == QUARTERS }

    private fun SessionLinkDriver.awaitNoPicture(where: String) =
        awaitQuarters(where) { shown -> shown.none { it in QUARTERS } }

    private fun SessionLinkDriver.awaitQuarters(
        where: String,
        done: (List<Int>) -> Boolean,
    ) {
        var shown = emptyList<Int>()
        val reached =
            runCatching {
                compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
                    shown = quarters(compose.onNode(terminal()).captureToImage().asAndroidBitmap())
                    done(shown)
                }
            }.isSuccess
        assertTrue("$where: the quarters were ${shown.map { "%08x".format(it) }}", reached)
    }

    /** The pixels in the middle of the picture's four quarters. */
    private fun quarters(screen: Bitmap): List<Int> =
        listOf(MIDDLE, SIDE - MIDDLE).flatMap { y -> listOf(MIDDLE, SIDE - MIDDLE).map { x -> screen.getPixel(x, y) } }

    private companion object {
        /** The picture is this many pixels wide and high, and a pixel of it is about one of the screen. */
        const val SIDE = 40
        const val MIDDLE = 10

        val QUARTERS = listOf(0xffe62828, 0xff28b43c, 0xff3250e6, 0xfff0c81e).map { it.toInt() }

        /**
         * Clears the screen, and prints a PNG with a color in each quarter: the bytes of `kitten icat` 0.51.1 after a
         * terminal answered that it takes images in the stream only, as a phone does.
         */
        const val PICTURE =
            "printf '\\033[2J\\033[H\\0337\\033[?r\\0338\\r\\033_Ga=T,q=2,f=100,s=40,v=40;" +
                "iVBORw0KGgoAAAANSUhEUgAAACgAAAAoAgMAAADxkFD+AAAADFBMVEXmKCgotDwyUObwyB44n++UAAAAHklEQVR42mNkYGBg" +
                "YAhlYGBgYGKAg+HBZFw1fP0GAK5BAaOQTCIEAAAAAElFTkSuQmCC\\033\\\\\\r\\n'"
    }
}
