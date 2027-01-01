package com.nickalie.ngterm.android.e2e

import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import org.junit.Assert.assertTrue
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit

// how the machine's scripts wait for the phone: until its sessions and pages name $1, or no longer do
internal const val WAIT_FOR_PAGES =
    "has() { ngtermctl tree --json | grep -q \"\$1\"; }\n" +
        "shown() { until has \"\$1\"; do sleep 0.3; done; }\n" +
        "gone() { while has \"\$1\"; do sleep 0.3; done; }\n"

private const val ANSWER_S = 10L

/** Waits until the page [name] covers its place. */
internal fun SessionLinkDriver.awaitPage(name: String) =
    compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasTestTag("page-$name")) > 0 }

/** Waits until the page [name] is no longer on the screen. */
internal fun SessionLinkDriver.awaitNoPage(name: String) =
    compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasTestTag("page-$name")) == 0 }

/** Presses the page bar's button that says [label]. */
internal fun SessionLinkDriver.pressInPage(
    label: Int,
    vararg args: Any,
) {
    val said = text(label, *args)
    compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasContentDescription(said)) > 0 }
    compose.onNodeWithContentDescription(said).performClick()
}

/** What [script] gives in the page on the screen, as JSON; `null` while there is none. */
internal fun SessionLinkDriver.askPage(script: String): String? {
    val answer = ArrayBlockingQueue<String>(1)
    var asked = false
    compose.runOnUiThread {
        compose.activity.window.decorView
            .webView()
            ?.also { asked = true }
            ?.evaluateJavascript(script) { answer += it ?: "null" }
    }
    return if (asked) answer.poll(ANSWER_S, TimeUnit.SECONDS) else null
}

/** Waits until [script] gives [value] in the page on the screen. */
internal fun SessionLinkDriver.awaitInPage(
    script: String,
    value: String,
) {
    val shown = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { askPage(script) == value } }.isSuccess
    assertTrue("$script gives ${askPage(script)}, not $value", shown)
}

/** Turns the device to [rotation] (`UiAutomation.ROTATION_FREEZE_…`) and waits for the app to be laid out for it. */
internal fun SessionLinkDriver.turn(
    rotation: Int,
    landscape: Boolean,
) {
    InstrumentationRegistry.getInstrumentation().uiAutomation.setRotation(rotation)
    compose.waitUntil(CONNECT_WAIT_MS) {
        val view = compose.activity.window.decorView
        view.width > 0 && (view.width > view.height) == landscape
    }
    compose.waitForIdle()
}

/** Closes the page on the screen with its bar's Close. */
internal fun SessionLinkDriver.closePage() = pressInPage(R.string.page_close)

private fun View.webView(): WebView? =
    when (this) {
        is WebView -> this
        is ViewGroup -> (0 until childCount).firstNotNullOfOrNull { getChildAt(it).webView() }
        else -> null
    }
