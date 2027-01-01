package com.nickalie.ngterm.core.fake

import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PageCookie
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageLoad
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageSetup
import com.nickalie.ngterm.core.ffi.PageText
import com.nickalie.ngterm.core.ffi.RemotePage
import java.util.concurrent.ConcurrentHashMap

/**
 * What a [FakeMobileCore] holds of pages: those [open], and what a test gives them. A test opens one with
 * `emit(MobileEvent.PageOpened(page, setup))` and commands its web view with `emit(MobileEvent.PageCommand(..))`; the
 * fake then follows it as the real core does where the app sees it.
 */
class FakePages {
    private val shown = ConcurrentHashMap<String, RemotePage>()

    /** The pages open and not closed since, by id. */
    val open: Map<String, RemotePage> get() = shown.toMap()

    /** The files the pages read, by address; any other read is refused. */
    val files: MutableMap<String, PageFile> = ConcurrentHashMap()

    /** What becomes of a page's navigation, by address; any other is allowed. */
    val navigations: MutableMap<String, PageNavigation> = ConcurrentHashMap()

    /** The answer to each request of a page, as JSON. */
    @Volatile var answer = "{}"

    /** What the core tells once a page session is opened, by session id, after its opening. */
    val sessionEvents: MutableMap<String, List<MobileEvent>> = ConcurrentHashMap()

    internal fun note(event: MobileEvent) {
        when (event) {
            is MobileEvent.PageOpened -> shown[event.page.id] = event.page
            is MobileEvent.PageChanged -> shown[event.page.id] = event.page
            is MobileEvent.PageClosed -> shown -= event.pageId
            else -> Unit
        }
    }

    // the page after its web view did what [report] says, or null when that changes nothing in it
    internal fun reported(
        pageId: String,
        report: PageReport,
    ): RemotePage? {
        val before = shown[pageId] ?: return null
        val after =
            when (report) {
                PageReport.Started -> {
                    before.copy(load = PageLoad.Loading)
                }

                PageReport.Finished -> {
                    before.copy(load = PageLoad.Loaded, contentShown = true)
                }

                is PageReport.Failed -> {
                    before.copy(load = PageLoad.Failed(report.reason))
                }

                is PageReport.Interrupted -> {
                    before.copy(load = PageLoad.Failed(report.reason))
                }

                is PageReport.Shown -> {
                    before.copy(
                        title = report.title,
                        canGoBack = report.canGoBack,
                        canGoForward = report.canGoForward,
                    )
                }

                else -> {
                    before
                }
            }
        return after.takeIf { it != before }
    }
}

/** Why a page's read of a file that [FakePages.files] doesn't hold is refused. */
const val NO_SUCH_FILE = "no such file"

/**
 * A page as a machine opens it over the session [sessionId] of [machineId], over its pane [paneId], or as the page
 * session itself ([isSession]). What a test doesn't care about is left plain: it is still to load, on a dark ground,
 * and shows no navigation.
 */
@Suppress("LongParameterList") // a page's place and what a test asks about it
fun fakePage(
    id: String = "page-1",
    machineId: String = "m1",
    sessionId: String = "s1",
    paneId: String? = null,
    isSession: Boolean = false,
    name: String = "guide.html",
    load: PageLoad = PageLoad.Loading,
): RemotePage =
    RemotePage(
        id = id,
        machineId = machineId,
        sessionId = sessionId,
        paneId = paneId,
        isSession = isSession,
        name = name,
        title = null,
        navigation = false,
        canGoBack = false,
        canGoForward = false,
        load = load,
        contentShown = load == PageLoad.Loaded,
        hidden = false,
        wantsFiles = false,
        searchable = false,
        background = "#1b2226",
    )

/** What a page's web view is made with: the page's own scheme alone, with its JavaScript off unless [javascript]. */
@Suppress("LongParameterList") // the parts of a setup, each of which a test may leave out
fun fakePageSetup(
    javascript: Boolean = false,
    handlers: List<PageHandler> = emptyList(),
    scripts: List<PageScript> = emptyList(),
    contentRules: String? = null,
    cookie: PageCookie? = null,
    text: PageText? = null,
): PageSetup =
    PageSetup(
        javascript = javascript,
        scheme = "ngterm-page",
        text = text,
        handlers = handlers,
        scripts = scripts,
        rendererWorld = "ngterm-renderer",
        contentRules = contentRules,
        cookie = cookie,
    )
