package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A program on a real machine asks whether the terminal shows images (the Kitty graphics protocol), learns that it
 * does, and prints one: its pixels are on the screen of the phone, they scroll with their row, and they go when the
 * program deletes them.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class TerminalImageE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aProgramsImageShowsScrollsWithItsRowAndGoes() =
        with(driver) {
            openANewSession(session)
            run(ASK)
            awaitTerminal("answer=_Gi=31;OK")

            run(SHOW + "echo; echo printed\n")
            awaitTerminal("printed")
            awaitTopLeft("the image at the top") { it == RED }
            screenshot("terminal-image")

            run("seq 200 299\n")
            awaitTerminal("299")
            awaitTopLeft("the image scrolled off") { it != RED }
            val terminal = hasContentDescription(text(R.string.terminal_description))
            var pulls = 0
            while (!rowsHave(RED) && pulls++ < MAX_PULLS) {
                compose.onNode(terminal).performTouchInput { swipeDown() }
                compose.waitForIdle()
            }
            assertTrue("the image never came back with its row", rowsHave(RED))
            screenshot("terminal-image-scrolled")

            run(SHOW + "sleep 1; printf '\\033_Ga=d,q=2,d=A\\033\\\\'; echo; echo deleted\n")
            awaitTerminal("deleted")
            awaitTopLeft("no image") { it != RED }
        }

    private fun SessionLinkDriver.picture() =
        compose
            .onNode(hasContentDescription(text(R.string.terminal_description)))
            .captureToImage()
            .asAndroidBitmap()

    private fun SessionLinkDriver.awaitTopLeft(
        what: String,
        done: (Int) -> Boolean,
    ) {
        var shown = 0
        val reached =
            runCatching {
                compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) {
                    shown = picture().getPixel(INSET_PX, INSET_PX)
                    done(shown)
                }
            }.isSuccess
        assertTrue("$what: the pixel was %08x".format(shown), reached)
    }

    /** Whether any row starts with [color]. */
    private fun SessionLinkDriver.rowsHave(color: Int): Boolean {
        val picture = picture()
        return (0 until picture.height).any { picture.getPixel(INSET_PX, it) == color }
    }

    private companion object {
        const val RED = 0xffff0000.toInt()

        /** Inside the first cell. */
        const val INSET_PX = 4
        const val MAX_PULLS = 20

        /** Asks as a program does before it sends an image, and prints the answer without its escape characters. */
        val ASK =
            """
            stty raw -echo
            printf '\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\033\\'
            r=@(dd bs=1 count=12 2>/dev/null | tr -d '\033\\')
            stty sane
            echo "answer=@r"

            """.trimIndent().replace('@', '$')

        /** Clears the screen and prints one red pixel over ten columns and five rows at its top. */
        const val SHOW = "printf '\\033[2J\\033[H\\033_Ga=T,q=2,f=24,s=1,v=1,c=10,r=5;/wAA\\033\\\\'\n"
    }
}
