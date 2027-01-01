package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.CatalogDriving.awaitRow
import com.nickalie.ngterm.android.e2e.CatalogDriving.openTheMachine
import com.nickalie.ngterm.android.e2e.PictureDriving.PICTURE
import com.nickalie.ngterm.android.e2e.PictureDriving.awaitPicture
import com.nickalie.ngterm.android.e2e.PictureDriving.awaitSpoken
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A session of the machine has a picture of `kitten icat` on its screen before the phone opens it for the first time.
 * After Take control the phone shows the picture in its colors over the text, TalkBack counts it, and the shell below
 * it got no input. The picture is there again when the phone comes back to the session.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class ImageBeforeAttachE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPictureOfASessionThatThePhoneDidNotOpenYetShows() =
        with(driver) {
            openANewSession(session)
            run(DRAW_IN_ANOTHER_SESSION.replace("NAME", linked))
            awaitTerminal("drawn-42")

            openTheSession()
            awaitPicture("the first time")
            awaitSpoken("1 image on the screen")
            screenshot("image-before-attach")
            // the prompt is bare: an answer of the terminal would stand on it
            val prompt = terminalText().substringAfter(BELOW).trim()
            assertTrue("the shell got input:\n${terminalText()}", prompt == PROMPT)
            compose.focusTerminal()
            run("echo typed-\$((40 + 2))\n")
            awaitTerminal("typed-42")
            awaitPicture("after a command")

            openTheSession()
            awaitTerminal("typed-42")
            awaitPicture("the second time")
            screenshot("image-after-a-return")
        }

    private fun SessionLinkDriver.openTheSession() {
        openTheMachine()
        awaitRow(linked)
        compose.onNodeWithText(linked).performClick()
        // the machine's own pane leads a session that the phone did not open yet
        val cover = text(R.string.session_take_control)
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(cover)) > 0 || BELOW in terminalText() }
        if (nodes(hasText(cover)) > 0) compose.onNodeWithText(cover).performClick()
        awaitTerminal(BELOW)
    }

    private companion object {
        /** The row below the picture. */
        const val BELOW = "below-the-picture"
        const val PROMPT = "ready>"

        /** Starts the session NAME, which draws the picture and then runs a shell, and waits until it did. */
        const val DRAW_IN_ANOTHER_SESSION =
            "$PICTURE >\"\$HOME/picture\"\n" +
                "printf '%s\\n' 'cat \"\$HOME/picture\"; echo $BELOW; PS1=\"$PROMPT \" exec sh -i' " +
                ">\"\$HOME/draw.sh\"\n" +
                "id=\$(ngtermctl session new --no-select --name NAME --command \"sh \$HOME/draw.sh\")\n" +
                "until ngtermctl session text --target \"\$id\" | grep -q $BELOW; do sleep 0.2; done\n" +
                "echo drawn-\$((40 + 2))\n"
    }
}
