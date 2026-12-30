package com.nickalie.ngterm.android.e2e

import android.app.UiAutomation
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithText
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The pages that a real machine opens over a session on the phone. A page of its files opens, goes to a linked page
 * and back, takes the soft keyboard's text, keeps its content through a rotation and while it is hidden, and closes on
 * both sides. A page of a web server on the machine's loopback comes through the ssh connection, and goes when the
 * machine takes it back.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class PageE2eTest {
    private val driver = SessionLinkDriver()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @get:Rule
    val rules: RuleChain = driver.rules

    @After
    fun turnBack() {
        instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_FREEZE_0)
        instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
    }

    @Test
    fun aPageOfTheMachineCoversTheSessionMovesHidesAndCloses() =
        with(driver) {
            openANewSession(session)
            run(MACHINE_SCRIPT)
            awaitPage("one.html")
            awaitText("First of $MARK")
            screenshot("page-open")
            assertEquals("the terminal is still there for a screen reader", "", terminalText())

            touch(By.textContains("to the second"))
            awaitText("Second of $MARK")
            pressInPage(R.string.page_back)
            awaitText("First of $MARK")
            awaitInPage("document.title", "\"First of $MARK\"")

            // the bridge answers for the page's own session
            awaitInPage("String(window.asked)", "\"answered\"")

            touch(By.clazz("android.widget.EditText"))
            instrumentation.typeKeys("abc")
            awaitInPage("document.getElementById('field').value", "\"abc\"")
            screenshot("page-keyboard")
            askPage("window.kept = 7; document.activeElement.blur(); 0")
            turn(UiAutomation.ROTATION_FREEZE_90, landscape = true)
            awaitPage("one.html")
            awaitInPage("window.kept", "7")
            screenshot("page-landscape")
            turn(UiAutomation.ROTATION_FREEZE_0, landscape = false)

            pressInPage(R.string.page_hide)
            awaitText(text(R.string.page_hidden, "one.html"))
            awaitNoPage("one.html")
            screenshot("page-hidden")
            pressInPage(R.string.page_show_named, "one.html")
            awaitPage("one.html")
            awaitInPage("window.kept + document.getElementById('field').value", "\"7abc\"")
            closePage()
            awaitNoPage("one.html")

            // the machine saw it go, and opens the page of its web server
            awaitText("Served $MARK")
            awaitInPage("document.body.innerText.trim()", "\"from the loopback\"")
            screenshot("page-forward")
            assertEquals("\"127.0.0.1\"", askPage("location.hostname"))
            assertEquals("the page reads its forward's cookie", "\"\"", askPage("document.cookie"))

            // at the page's word the machine takes it back, and the terminal shows again
            askPage("fetch('/bye'); 0")
            awaitTerminal("taken-back")
            assertFalse(nodes(hasText("Served $MARK")) > 0)
            compose.onNodeWithText(session).assertExists()
            screenshot("page-taken-back")
        }

    // a finger's touch on what the page shows, found as a screen reader finds it
    private fun touch(what: BySelector) {
        val found = UiDevice.getInstance(instrumentation).wait(Until.findObject(what), CONNECT_WAIT_MS)
        checkNotNull(found) { "the page shows no $what" }.click()
    }

    private companion object {
        const val MARK = "qa-page"

        // typed into the terminal key by key, so it is short
        const val MACHINE_SCRIPT =
            WAIT_FOR_PAGES +
                "d=\$(mktemp -d); cd \"\$d\"\n" +
                "echo \"<title>First of $MARK</title><p><a href=two.html>to the second</a>" +
                "<p><input id=field><script>ngterm.request('tree')" +
                ".then(()=>{asked='answered'},e=>{asked=String(e)})</script>\" >one.html\n" +
                "echo '<title>Second of $MARK</title><p>two' >two.html\n" +
                "mkdir web; echo '<title>Served $MARK</title>from the loopback' >web/index.html\n" +
                "(cd web; exec python3 -Iu -m http.server 0 --bind 127.0.0.1 >../log 2>&1) & served=\$!\n" +
                "until p=\$(grep -o 'port [0-9]*' log); do sleep 0.2; done; p=\${p#port }\n" +
                "o() { ngtermctl session overlay \"\$@\" --target \"\$NGTERM_SESSION_ID\"; }\n" +
                "o open --html one.html --js --navigation --cwd \"\$d\"\n" +
                "shown one.html; gone one.html\n" +
                "o open --url http://127.0.0.1:\$p\n" +
                "until grep -q /bye log; do sleep 0.3; done; o close; kill \$served\n" +
                "printf '%s-%s\\n' taken back\n"
    }
}
