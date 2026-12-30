package com.nickalie.ngterm.android.e2e

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.DARK
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.LIGHT
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A session takes the colors of its machine as the defaults of its terminal: a change on the machine shows at once and
 * keeps the screen, a color that a program sets wins until its reset, and a machine that stops sending its look
 * leaves the app's own. The programs ask for the ground (OSC 11), and the picture of the terminal shows it.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own. The machine has no window and so no look: `e2e-look` names the one it sends (scripts/lib/look_relay.py).
 */
@RunWith(AndroidJUnit4::class)
class HostLookE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aSessionTakesTheLookOfItsMachineAndAProgramsColorsWin() =
        with(driver) {
            openANewSession(session)
            // no look yet: the app's own, in the light appearance
            run(ASKS + "ground own $APP_GROUND\nscheme side '$LIGHT'\n")
            awaitTerminal("own=]11;rgb:$APP_GROUND")
            awaitTerminal("side=$LIGHT")

            run(ASKS + "echo written before\ne2e-look dark\nground host $DARK_GROUND\nscheme hosts '$DARK'\n")
            awaitTerminal("host=]11;rgb:$DARK_GROUND")
            awaitTerminal("hosts=$DARK")
            // the change keeps the screen
            awaitTerminal("written before")
            screenshot("host-look-dark")

            // the program's own ground hides the light look's, so its side says that it is there
            run(
                ASKS + "printf '\\033]11;#102030\\033\\\\'\ne2e-look light\n" +
                    "scheme now '$LIGHT'\nground program $PROGRAM_GROUND\n",
            )
            awaitTerminal("now=$LIGHT")
            awaitTerminal("program=]11;rgb:$PROGRAM_GROUND")
            awaitGround(PROGRAM_PIXEL)
            run("printf '\\033]111\\033\\\\'\n")
            awaitGround(LIGHT_PIXEL)
            screenshot("host-look-light")

            run(ASKS + "e2e-look none\nground gone $APP_GROUND\n")
            awaitTerminal("gone=]11;rgb:$APP_GROUND")
        }

    private companion object {
        /** Drafting's ground, the app's own in the light appearance. */
        const val APP_GROUND = "f6f6/f8f8/f8f8"

        /** The grounds of the looks in scripts/lib/look_relay.py. */
        const val DARK_GROUND = "2828/2a2a/3636"
        const val LIGHT_PIXEL = 0xfffdf6e3.toInt()

        /** The ground that the program sets. */
        const val PROGRAM_GROUND = "1010/2020/3030"
        const val PROGRAM_PIXEL = 0xff102030.toInt()

        /**
         * Shell functions: `ground NAME COLOR` prints the terminal's ground as NAME once it is COLOR, or as it is after
         * ten seconds, and `scheme NAME REPORT` its light or dark in the same way.
         */
        val ASKS =
            """
            ask() {
              stty raw -echo
              printf "@1"
              r=@(dd bs=1 count="@2" 2>/dev/null | tr -d '\033\\')
              stty sane
            }
            await() {
              for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
                ask "@3" "@4"
                [ "@r" = "@2" ] && break
                sleep 0.5
              done
              printf '%s=%s\n' "@1" "@r"
            }
            ground() { await "@1" "]11;rgb:@2" '\033]11;?\033\\' 25; }
            scheme() { await "@1" "@2" '\033[?996n' 9; }

            """.trimIndent().replace('@', '$')
    }
}
