package com.nickalie.ngterm.android.e2e

import android.view.KeyEvent
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.performClick
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import java.net.Socket

private const val SHELL_WAIT_MS = 60_000L
private const val PING_WAIT_MS = 3_000L
private val ADDENDS = 100_000 until 999_999

private val instrumentation get() = InstrumentationRegistry.getInstrumentation()

/** The screen of the shown terminal as TalkBack reads it: its rows, one on each line. */
internal fun AndroidComposeTestRule<*, MainActivity>.terminalText(): String =
    runCatching {
        onAllNodes(terminal())
            .fetchSemanticsNodes()
            .mapNotNull { it.config.getOrNull(SemanticsProperties.Text) }
            .flatten()
            .joinToString("\n") { it.text }
    }.getOrDefault("")

/** Waits until a terminal is on the screen, with no cover over it. */
internal fun AndroidComposeTestRule<*, MainActivity>.awaitTerminalShown() =
    waitUntil("a terminal is on the screen", SHELL_WAIT_MS) {
        onAllNodes(terminal()).fetchSemanticsNodes().isNotEmpty()
    }

/** Gives the shown terminal the focus, which the typed keys go to: with no hardware keyboard, only a tap does. */
internal fun AndroidComposeTestRule<*, MainActivity>.focusTerminal() {
    onNode(terminal()).performClick()
    // the rule runs what the tap starts only when the test asks
    waitForIdle()
}

/**
 * Gives the terminal the focus and waits until its shell takes what is typed. The text of a shell that starts is no
 * sign of that: a sum goes until the shell answers it and draws its next prompt.
 */
internal fun AndroidComposeTestRule<*, MainActivity>.awaitPrompt() {
    waitUntil("the terminal shows the shell", SHELL_WAIT_MS) { terminalText().isNotBlank() }
    focusTerminal()
    // any POSIX shell and fish answer it, and a part of it leaves no command that reads the next lines
    val addend = ADDENDS.random()
    val answer = (addend + 1).toString()
    val answered = { terminalText().substringAfterLast(answer, missingDelimiterValue = "").isNotBlank() }
    val deadline = System.currentTimeMillis() + SHELL_WAIT_MS
    while (!answered()) {
        assertTrue("the shell never answered:\n${terminalText()}", System.currentTimeMillis() < deadline)
        instrumentation.typeKeys("expr $addend + 1")
        instrumentation.pressKey(KeyEvent.KEYCODE_ENTER)
        runCatching { waitUntil(PING_WAIT_MS) { answered() } }
    }
}

/** Types [line] at the prompt as a hardware keyboard does, and Enter once the terminal shows all of it. */
internal fun AndroidComposeTestRule<*, MainActivity>.typeLine(line: String) {
    instrumentation.typeKeys(line)
    // a row that ends in a space shows none
    val whole = line.squeezed()
    val echoed = runCatching { waitUntil(SHELL_WAIT_MS) { whole in terminalText().squeezed() } }.isSuccess
    assertTrue("the shell never echoed $line:\n${terminalText()}", echoed)
    instrumentation.pressKey(KeyEvent.KEYCODE_ENTER)
}

/** Runs [script] in the shown shell, from a file on the machine: only one short line goes through the keyboard. */
internal fun AndroidComposeTestRule<*, MainActivity>.runOnTheMachine(script: String) {
    val file = "qa-run-${System.nanoTime()}.sh"
    putOnTheMachine(file, script)
    typeLine("sh ~/$file")
}

/** Writes [text] to [file] in the home directory of the machine, through scripts/lib/pairing_desk.py. */
internal fun putOnTheMachine(
    file: String,
    text: String,
) = Socket("127.0.0.1", scriptArgument("e2eScriptsPort").toInt()).use { machine ->
    val bytes = text.toByteArray()
    machine.getOutputStream().write("$file ${bytes.size}\n".toByteArray() + bytes)
    assertEquals("the machine did not take $file", "ok", machine.getInputStream().bufferedReader().readLine())
}

private fun String.squeezed(): String = filterNot(Char::isWhitespace)

private fun AndroidComposeTestRule<*, MainActivity>.terminal(): SemanticsMatcher =
    hasContentDescription(activity.getString(R.string.terminal_description))
