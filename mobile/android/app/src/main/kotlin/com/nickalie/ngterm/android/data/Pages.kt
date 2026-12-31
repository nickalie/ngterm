package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.android.page.PageBrowser
import com.nickalie.ngterm.android.page.PageBrowsers
import com.nickalie.ngterm.android.page.PageHost
import com.nickalie.ngterm.android.page.groundOf
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageEnd
import com.nickalie.ngterm.core.ffi.PageSessionState
import com.nickalie.ngterm.core.ffi.PageSetup
import com.nickalie.ngterm.core.ffi.PageTheme
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.RemotePage
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * A page that a machine opened, as the app shows it: what the core last said of it ([page]), what draws it
 * ([browser]), the address that the user may open in the browser until they answered ([offer]), whether they have read
 * that the page takes no files here ([filesNoteRead]), whether its content is gone from the screen ([broken]), and
 * whether it wanted a file to download, until they have read that it gets none ([downloadRefused]).
 */
data class OpenPage(
    val page: RemotePage,
    val browser: PageBrowser,
    val offer: String? = null,
    val filesNoteRead: Boolean = false,
    val broken: Boolean = false,
    val downloadRefused: Boolean = false,
) {
    /** The page's id at the core. */
    val id: String get() = page.id

    /** The session that the page covers, or the page session itself. */
    val session: SessionKey get() = SessionKey(page.machineId, page.sessionId)

    /** Whether the page has content to look at. */
    val shows: Boolean get() = page.contentShown && !broken
}

/** How a page session that the user opened stands. */
sealed interface PageSessionLife {
    /** Whether the core holds the session open. */
    val held: Boolean get() = true

    /** The machine has not handed the page over yet. */
    data object Opening : PageSessionLife

    /** Its page shows. */
    data object Live : PageSessionLife

    /** The machine, or the page's connection, went; the core tries again by itself. */
    data object Reconnecting : PageSessionLife

    /** The machine refused the page, for [reason]: the user may open it again. */
    data class Failed(
        val reason: String,
    ) : PageSessionLife {
        override val held: Boolean get() = false
    }

    /** It ended on its machine. */
    data object Gone : PageSessionLife {
        override val held: Boolean get() = false
    }
}

/** The pages open, oldest first ([pages]), and the page sessions the user opened and did not leave ([sessions]). */
data class PagesState(
    val pages: List<OpenPage> = emptyList(),
    val sessions: Map<SessionKey, PageSessionLife> = emptyMap(),
) {
    /** The page that covers the whole of [session], if one shows. */
    fun over(session: SessionKey): OpenPage? =
        pages.lastOrNull { it.session == session && it.page.paneId == null && !it.page.isSession && !it.page.hidden }

    /** The page that covers [pane], if one shows. */
    fun over(pane: PaneRef): OpenPage? =
        pages.lastOrNull { it.session == pane.session && it.page.paneId == pane.paneId && !it.page.hidden }

    /** The hidden pages of [session] and its panes, oldest first. */
    fun hidden(session: SessionKey): List<OpenPage> = pages.filter { it.session == session && it.page.hidden }

    /** The page of the page session [session], once its machine has handed it over. */
    fun of(session: SessionKey): OpenPage? = pages.lastOrNull { it.session == session && it.page.isSession }

    /** The page sessions that the core holds open, by machine id. */
    val held: Map<String, Set<String>>
        get() =
            sessions
                .filterValues { it.held }
                .keys
                .groupBy({ it.machineId }, { it.sessionId })
                .mapValues { it.value.toSet() }
}

/**
 * The pages that the machines opened, and the page sessions that the user holds open.
 *
 * A machine opens a page over an attached session or one of its panes, and the core hands it over, changes it and
 * takes it back; each page has a web view of its own (what [browsers] makes) from the moment it opens until it closes,
 * wherever it shows and while it is hidden. A page session is one that the user opened from a list ([open]): it stays
 * open as an attached session does, until the user leaves it, it ends on its machine, or its machine is disconnected.
 *
 * The core tells of pages on its own thread, and they are taken in order in [scope], the main thread's, where the web
 * views live. Every call here is the main thread's.
 */
@Suppress("TooManyFunctions") // a function for each thing the user does with a page
class Pages(
    private val scope: CoroutineScope,
    private val connections: Connections,
    private val browsers: PageBrowsers,
) {
    private val events = Channel<MobileEvent>(Channel.UNLIMITED)
    private val shown = MutableStateFlow(PagesState())
    private var theme: PageTheme? = null

    /** The pages open and the page sessions held. */
    val state: StateFlow<PagesState> = shown.asStateFlow()

    /** The sessions this app keeps a connection for, by machine id: the attached ones and the open page sessions. */
    val holding: StateFlow<Map<String, Set<String>>> =
        combine(connections.attached, shown) { attached, now -> attached.plusHeld(now) }
            .stateIn(scope, SharingStarted.Eagerly, connections.attached.value)

    init {
        connections.listen { if (it.isOfPages) events.trySend(it) }
        connections.watchDisconnects(::disconnected)
        scope.launch { for (event in events) take(event) }
    }

    /** Tells the core that the app shows pages, so the machines hand theirs over. */
    fun showPages() = tell { showPages(true) }

    /** Draws the pages in [next], those open now included. */
    fun wear(next: PageTheme) {
        if (next == theme) return
        theme = next
        tell { setPageTheme(next) }
    }

    /** Opens the page session [session], or opens it again after it failed; one held open stays as it is. */
    fun open(session: SessionKey) {
        if (shown.value.sessions[session]?.held == true) return
        stands(session, PageSessionLife.Opening)
        tell { openPageSession(session.machineId, session.sessionId) }
    }

    /** Leaves the page session [session], which stays on its machine. */
    fun leave(session: SessionKey) {
        val life = shown.value.sessions[session] ?: return
        shown.update { it.copy(sessions = it.sessions - session) }
        if (life.held) tell { closePageSession(session.machineId, session.sessionId) }
    }

    /** Leaves every page session. */
    fun leaveAll() =
        shown.value.sessions.keys
            .forEach(::leave)

    /** Closes [page], on its machine too; a page session is only left. */
    fun close(page: OpenPage) = if (page.page.isSession) leave(page.session) else tell { closePage(page.id) }

    /** Hides [page], which stays loaded, or shows it again. */
    fun hide(
        page: OpenPage,
        hidden: Boolean,
    ) = tell { hidePage(page.id, hidden) }

    /** Loads again what [page] shows. */
    fun reload(page: OpenPage) = tell { reloadPage(page.id) }

    /** Tries the load of [page] that failed again: a refused file, or else what the page shows. */
    fun retry(page: OpenPage) {
        if (!page.browser.retry()) reload(page)
    }

    /** Goes a step back in [page], or [forward]. */
    fun navigate(
        page: OpenPage,
        forward: Boolean,
    ) = tell { navigatePage(page.id, forward) }

    /** Opens the search field of [page], which shows a text file or a log. */
    fun search(page: OpenPage) = tell { searchPage(page.id) }

    /** The user answered the offer to open an address of [page] in the browser. */
    fun offerAnswered(page: OpenPage) = change(page.id) { it.copy(offer = null) }

    /** The user has read that [page] takes no files here. */
    fun filesNoteRead(page: OpenPage) = change(page.id) { it.copy(filesNoteRead = true) }

    /** The user has read that [page] gets no download. */
    fun downloadNoteRead(page: OpenPage) = change(page.id) { it.copy(downloadRefused = false) }

    private fun take(event: MobileEvent) {
        when (event) {
            is MobileEvent.PageOpened -> opened(event.page, event.setup)
            is MobileEvent.PageChanged -> changed(event.page)
            is MobileEvent.PageCommand -> command(event.pageId, event.command)
            is MobileEvent.PageClosed -> closed(event)
            is MobileEvent.PageSession -> sessionStands(event)
            else -> Unit
        }
    }

    private fun opened(
        page: RemotePage,
        setup: PageSetup,
    ) {
        end(page.id)
        val browser = browsers.make(page, setup, Host(page.id))
        shown.update { it.copy(pages = it.pages + OpenPage(page, browser)) }
    }

    private fun changed(page: RemotePage) {
        val open = shown.value.pages.firstOrNull { it.id == page.id } ?: return
        if (open.page.background != page.background) open.browser.wear(groundOf(page))
        change(page.id) { it.copy(page = page) }
    }

    private fun command(
        pageId: String,
        command: PageCommand,
    ) {
        shown.value.pages
            .firstOrNull { it.id == pageId }
            ?.browser
            ?.perform(command)
    }

    private fun closed(event: MobileEvent.PageClosed) {
        end(event.pageId)
        // a session left here, or its machine's disconnect, is out of the sessions already
        val session = SessionKey(event.machineId, event.sessionId)
        if (event.end == PageEnd.TAKEN_BACK && shown.value.sessions[session]?.held == true) {
            stands(session, PageSessionLife.Gone)
        }
    }

    private fun sessionStands(event: MobileEvent.PageSession) {
        // the core's word on a session left meanwhile changes nothing
        val session = SessionKey(event.machineId, event.sessionId)
        if (session in shown.value.sessions) stands(session, event.state.life)
    }

    private fun stands(
        session: SessionKey,
        life: PageSessionLife,
    ) = shown.update { it.copy(sessions = it.sessions + (session to life)) }

    private fun end(pageId: String) {
        val open = shown.value.pages.firstOrNull { it.id == pageId } ?: return
        shown.update { now -> now.copy(pages = now.pages.filter { it.id != pageId }) }
        open.browser.close()
    }

    private fun change(
        pageId: String,
        to: (OpenPage) -> OpenPage,
    ) = shown.update { now -> now.copy(pages = now.pages.map { if (it.id == pageId) to(it) else it }) }

    private fun disconnected(machineId: String) =
        shown.update { now -> now.copy(sessions = now.sessions.filterKeys { it.machineId != machineId }) }

    private fun tell(call: MobileCoreInterface.() -> Unit) {
        try {
            connections.core.call()
        } catch (_: MobileException) {
            // a core that has stopped shows no page
        }
    }

    private inner class Host(
        private val pageId: String,
    ) : PageHost {
        override fun offer(address: String) = change(pageId) { it.copy(offer = address) }

        override fun close() {
            shown.value.pages
                .firstOrNull { it.id == pageId }
                ?.let(this@Pages::close)
        }

        override fun broken(broken: Boolean) = change(pageId) { it.copy(broken = broken) }

        override fun downloadRefused() = change(pageId) { it.copy(downloadRefused = true) }
    }
}

private val MobileEvent.isOfPages: Boolean
    get() =
        this is MobileEvent.PageOpened || this is MobileEvent.PageChanged || this is MobileEvent.PageCommand ||
            this is MobileEvent.PageClosed || this is MobileEvent.PageSession

private val PageSessionState.life: PageSessionLife
    get() =
        when (this) {
            PageSessionState.Opening -> PageSessionLife.Opening
            PageSessionState.Live -> PageSessionLife.Live
            PageSessionState.Reconnecting -> PageSessionLife.Reconnecting
            is PageSessionState.Failed -> PageSessionLife.Failed(reason)
        }

private fun Map<String, Set<String>>.plusHeld(state: PagesState): Map<String, Set<String>> =
    state.held.entries.fold(this) { all, (machine, sessions) ->
        all + (machine to all[machine].orEmpty() + sessions)
    }
