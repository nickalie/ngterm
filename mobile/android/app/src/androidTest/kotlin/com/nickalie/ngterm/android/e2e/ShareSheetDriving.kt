package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import com.nickalie.ngterm.android.MainActivity
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.logs.LogsViewModel
import org.junit.Assert.assertEquals
import java.io.File

/** The system draws its first share sheet after a boot in much more time than the next ones. */
private const val SHEET_WAIT_MS = 60_000L

private val instrumentation get() = InstrumentationRegistry.getInstrumentation()
private val device get() = UiDevice.getInstance(instrumentation)
private val app get() = By.pkg(instrumentation.targetContext.packageName).depth(0)

/** Where the app puts the log that it shares. */
internal fun exportDir() = File(instrumentation.targetContext.cacheDir, LogsViewModel.EXPORT_DIR)

private fun exported() = exportDir().walk().firstOrNull { it.name == LogsViewModel.EXPORT_NAME }

/** Presses Share on the Logs page and waits for the system's share sheet over the app. Gives the shared file. */
internal fun AndroidComposeTestRule<*, MainActivity>.shareTheLog(): File {
    onNodeWithText(activity.getString(R.string.logs_share)).performClick()
    // the test's clock draws the frames that hand the file over, so they are waited for through it
    waitUntil("the app wrote the log that it shares", SHEET_WAIT_MS) { exported() != null }
    waitForIdle()
    // the sheet is the system's: the app is no longer the window on top
    assertEquals("the share sheet opened", true, device.wait(Until.gone(app), SHEET_WAIT_MS))
    return requireNotNull(exported())
}

/** Waits until the share sheet is gone and the app is on top again. */
internal fun awaitNoShareSheet() =
    assertEquals("the app is back from the share sheet", true, device.wait(Until.hasObject(app), SHEET_WAIT_MS))
