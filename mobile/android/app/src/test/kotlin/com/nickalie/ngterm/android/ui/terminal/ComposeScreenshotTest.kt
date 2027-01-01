package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.ui.test.junit4.v2.createComposeRule
import com.github.takahirom.roborazzi.ExperimentalRoborazziApi
import com.github.takahirom.roborazzi.captureScreenRoboImage
import com.nickalie.ngterm.android.ui.SampleSessions
import com.nickalie.ngterm.android.ui.SessionsSample
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.PaneRef
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import kotlin.coroutines.EmptyCoroutineContext

/**
 * The compose sheet (src/test/screenshots/terminal): two lines ready to insert, light and dark and at font scale 2, and
 * a draft that waits for its paused pane, and a phone on its side. The window is
 * Robolectric's own but tall enough for the whole sheet: under a phone's qualifiers its layout of a text
 * field in a dialog never settles.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "h500dp")
class ComposeScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @OptIn(ExperimentalRoborazziApi::class)
    private fun capture(
        name: String,
        paused: Boolean = false,
    ) {
        val pane = PaneRef("m1", "s1", "P1")
        val drafts = ComposeDrafts().apply { write(pane, "Read docs/plans first.\nThen fix the login test.") }
        val terminal = if (paused) null else TerminalState(SelectingPane(), EmptyCoroutineContext)
        compose.setContent {
            NgtermTheme {
                SessionsSample(SampleSessions)
                ComposeSheet(drafts, pane, shown = pane, terminal, session = "docs-site", onInsert = {})
            }
        }
        compose.waitForIdle()
        captureScreenRoboImage("src/test/screenshots/terminal/$name.png")
    }

    @Test
    fun composeLight() = capture("compose_light")

    @Test
    @Config(qualifiers = "+night")
    fun composeDark() = capture("compose_dark")

    @Test
    fun composeFont2() {
        RuntimeEnvironment.setFontScale(2f)
        capture("compose_font2")
    }

    @Test
    @Config(qualifiers = "w891dp-h411dp-land")
    fun composeLandscape() = capture("compose_landscape")

    @Test
    @Config(qualifiers = "w891dp-h411dp-land-night")
    fun composeLandscapeDark() = capture("compose_landscape_dark")

    @Test
    fun composePaused() = capture("compose_paused", paused = true)
}
