package com.nickalie.ngterm.android.ui.page

import android.content.Context
import android.graphics.Color
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onRoot
import com.github.takahirom.roborazzi.captureRoboImage
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.LiveSession
import com.nickalie.ngterm.android.data.OpenPage
import com.nickalie.ngterm.android.data.PageSessionLife
import com.nickalie.ngterm.android.data.PagesState
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.page.PageBrowser
import com.nickalie.ngterm.android.ui.Window
import com.nickalie.ngterm.android.ui.WindowRule
import com.nickalie.ngterm.android.ui.session.AttachedSession
import com.nickalie.ngterm.android.ui.session.OpenSession
import com.nickalie.ngterm.android.ui.session.SessionScreen
import com.nickalie.ngterm.android.ui.session.SessionViewActions
import com.nickalie.ngterm.android.ui.terminal.HasLook
import com.nickalie.ngterm.android.ui.terminal.SelectingPane
import com.nickalie.ngterm.android.ui.terminal.TerminalState
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakePage
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageLoad
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.RemoteLayout
import com.nickalie.ngterm.core.ffi.StreamState
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.GraphicsMode
import kotlin.coroutines.EmptyCoroutineContext

/**
 * A machine's pages (src/test/screenshots/page) on a phone and in a wide window, light and dark: over a session, over
 * one pane of a split, hidden, asking for files, loading, failed, at a large text size, and as a session of their own.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PageScreenshotTest(
    private val window: Window,
) {
    private val compose = createComposeRule()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(WindowRule(window)).around(compose)

    private val key = SessionKey("m1", "s1")
    private val dark = window.name.endsWith("dark")
    private val compact = window.name.startsWith("compact")
    private val guide =
        fakePage(load = PageLoad.Loaded).copy(
            name = "guide.html",
            title = "How to install the server",
            navigation = true,
            canGoBack = true,
            background = if (dark) "#1b2226" else "#f6f8f8",
        )

    private inner class Drawn : PageBrowser {
        private var view: TextView? = null

        override fun perform(command: PageCommand) = Unit

        override fun wear(background: Int) = Unit

        override fun retry() = false

        override fun attach(context: Context): View =
            TextView(context).also {
                it.text = "Install the server\n\nCopy the program to the machine and start it."
                it.setTextColor(if (dark) Color.WHITE else Color.BLACK)
                it.setPadding(PADDING, PADDING, PADDING, PADDING)
                view = it
            }

        override fun detach() {
            (view?.parent as? ViewGroup)?.removeView(view)
        }

        override fun close() = Unit
    }

    private fun shoot(
        scene: String,
        content: @Composable () -> Unit,
    ) {
        compose.setContent { NgtermTheme(darkTheme = dark) { Surface { content() } } }
        compose.waitForIdle()
        compose.onRoot().captureRoboImage("src/test/screenshots/page/${scene}_$window.png")
    }

    private fun over(
        scene: String,
        open: OpenPage,
    ) = shoot(scene) { Session(ShownPages(PagesState(listOf(open)))) }

    @Composable
    private fun Session(pages: ShownPages) {
        val layout = RemoteLayout(listOf("P1", "P2"), "P1", "vertical", true)
        val live = LiveSession(StreamState.Connected, null, null, layout, null, emptyMap())
        SessionScreen(
            session = AttachedSession(key, "build-01", "docs-site", null, null, Link.Connected, live),
            focused = "P1",
            panes = states(),
            failures = emptyMap(),
            compact = compact,
            actions = ACTIONS,
            pages = pages,
        )
    }

    @Composable
    private fun states(): Map<PaneRef, TerminalState> {
        val made =
            remember {
                listOf("P1", "P2").associate {
                    val pane = SelectingPane(listOf("$ make install", "Install 3 files", "$ "))
                    PaneRef("m1", "s1", it) to (pane to TerminalState(pane, EmptyCoroutineContext))
                }
            }
        DisposableEffect(made) {
            made.values.forEach { (pane, state) -> pane.onWake = state::dirty }
            onDispose { made.values.forEach { (pane, _) -> pane.onWake = null } }
        }
        for ((_, state) in made.values) HasLook(state, NgtermTheme.terminal)
        return made.mapValues { it.value.second }
    }

    @Test
    fun overTheSession() = over("session", OpenPage(guide, Drawn()))

    @Test
    fun overOnePane() = over("pane", OpenPage(guide.copy(paneId = "P1", searchable = true), Drawn()))

    @Test
    fun hidden() = over("hidden", OpenPage(guide.copy(hidden = true), Drawn()))

    @Test
    fun wantsFiles() = over("files", OpenPage(guide.copy(wantsFiles = true), Drawn()))

    @Test
    fun downloadRefused() = over("download", OpenPage(guide, Drawn(), downloadRefused = true))

    @Test
    fun loading() = over("loading", OpenPage(guide.copy(load = PageLoad.Loading, contentShown = false), Drawn()))

    @Test
    fun failed() {
        val failed = guide.copy(load = PageLoad.Failed("the page's server does not answer"), contentShown = false)
        over("failed", OpenPage(failed, Drawn()))
    }

    @Test
    fun largeText() {
        RuntimeEnvironment.setFontScale(2f)
        over("large_text", OpenPage(guide.copy(searchable = true), Drawn()))
        RuntimeEnvironment.setFontScale(1f)
    }

    private fun session(
        scene: String,
        life: PageSessionLife,
        page: Boolean = true,
    ) {
        val docs = SessionKey("m1", "s3")
        val shown = OpenPage(guide.copy(sessionId = "s3", isSession = true, name = "docs"), Drawn())
        val state = PagesState(if (page) listOf(shown) else emptyList(), mapOf(docs to life))
        shoot(scene) { PageSessionView(OpenSession.Page(docs, "docs", "build-01", life), ShownPages(state)) }
    }

    @Test
    fun sessionOpening() = session("own_opening", PageSessionLife.Opening, page = false)

    @Test
    fun sessionReconnecting() = session("own_reconnecting", PageSessionLife.Reconnecting)

    @Test
    fun sessionRefused() =
        session("own_refused", PageSessionLife.Failed("the machine did not answer in time"), page = false)

    @Test
    fun sessionGone() = session("own_gone", PageSessionLife.Gone, page = false)

    companion object {
        private const val PADDING = 32
        private val ACTIONS =
            SessionViewActions(
                onBack = {},
                onFocus = { _, _ -> },
                onShow = { _, _ -> },
                onRetry = { _, _ -> },
                onTakeLead = {},
                onDetach = {},
                onEnd = {},
                onNextSession = {},
                onPreviousSession = {},
            )

        @JvmStatic
        @ParameterizedRobolectricTestRunner.Parameters(name = "{0}")
        fun windows() =
            listOf(
                Window("compact_dark", "w411dp-h891dp-night-xhdpi"),
                Window("compact_light", "w411dp-h891dp-xhdpi"),
                Window("expanded_dark", "w1280dp-h800dp-land-night-mdpi"),
                Window("expanded_light", "w1280dp-h800dp-land-mdpi"),
            ).map { arrayOf<Any>(it) }
    }
}
