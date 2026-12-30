package com.nickalie.ngterm.android.ui.session

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.data.ChatViews
import com.nickalie.ngterm.android.data.Create
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.LiveSession
import com.nickalie.ngterm.android.data.MachinePeer
import com.nickalie.ngterm.android.data.PageSessionLife
import com.nickalie.ngterm.android.data.PagesState
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.data.StoredMachine
import com.nickalie.ngterm.android.data.badge
import com.nickalie.ngterm.android.data.families
import com.nickalie.ngterm.android.data.offersChat
import com.nickalie.ngterm.android.data.reason
import com.nickalie.ngterm.android.data.session
import com.nickalie.ngterm.android.ui.chat.PaneView
import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.ListedSession
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.PaneSize
import com.nickalie.ngterm.core.ffi.RemoteSession
import com.nickalie.ngterm.core.ffi.StreamState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** An agent's status as the origin sets it: its words, `#rrggbb` color, its shape's wire name, whether it blinks. */
data class AgentStatus(
    val text: String,
    val color: String?,
    val shape: String?,
    val blinks: Boolean = false,
)

/**
 * An attached session as the app shows it: its [machine]'s name, its [name], [context] and agent [status] (the stream's
 * when it has them, the machine's last listing's otherwise), its machine's [link], its stream's [live] state,
 * whether its panes running an agent show as a chat ([chatView]: off while Settings' is, else its own choice; off too
 * while one of them shows the terminal picked for it), whether its menus show Chat view ([chatViewItem]: Settings' is
 * on), whether this
 * device is [taking] its lead, its parent's name when it is a companion ([companionOf]), whether it is [nested]
 * under that parent, attached too and listed above it, whether its Duplicate is under way ([duplicating]),
 * whether Duplicate takes a tap ([canDuplicate]: not while any create is under way, from any screen), whether its
 * listing says it [ended] (it shows its server scratch while one runs), the app it is a session of ([peer], when
 * a listing said another than ngterm; `null`: ngterm, or not said), its working directory there ([cwd]), the parent
 * it is nested under ([parent], when [nested]), and how many attached sessions the list holds under it
 * ([companions]), whether they are hidden ([collapsed]) and whether its row offers to hide or show them
 * ([collapsible]), and what its page shows when it is a page session ([page], the machine's word).
 */
data class AttachedSession(
    val key: SessionKey,
    val machine: String,
    val name: String,
    val context: String?,
    val status: AgentStatus?,
    val link: Link,
    val live: LiveSession,
    val chatView: Boolean = ChatViews().enabled,
    val chatViewItem: Boolean = true,
    val taking: Boolean = false,
    val companionOf: String? = null,
    val nested: Boolean = false,
    val duplicating: Boolean = false,
    val canDuplicate: Boolean = true,
    val ended: Boolean = false,
    val peer: MachinePeer? = null,
    val cwd: String = "",
    val parent: String? = null,
    val companions: Int = 0,
    val collapsed: Boolean = false,
    val collapsible: Boolean = false,
    val page: String? = null,
) {
    /** The name of the app without a chat view it is a session of, or `null` when its app has one. */
    val noChatOn: String? get() = peer?.takeUnless { it.offersChat }?.badge
}

/** A machine's attached sessions, in its listing's order by family (a parent, then its companions under it). */
data class AttachedGroup(
    val machineId: String,
    val machine: String,
    val sessions: List<AttachedSession>,
)

/** The session open in the session view. */
sealed interface OpenSession {
    val key: SessionKey

    /**
     * Attached: [session], with the pane selected ([focused]; `null` before its layout arrives), the one every key
     * goes to, and how each of its panes running an agent shows ([views], by pane id; a pane not there shows its
     * terminal, with no switch).
     */
    data class Live(
        val session: AttachedSession,
        val focused: String?,
        val views: Map<String, PaneView> = emptyMap(),
    ) : OpenSession {
        override val key: SessionKey get() = session.key
    }

    /** A page session, named [name] on [machine]: how it stands ([life]). */
    data class Page(
        override val key: SessionKey,
        val name: String,
        val machine: String,
        val life: PageSessionLife,
    ) : OpenSession

    /** Ended on its machine while it was open, last seen as [name] on [machine]. */
    data class Gone(
        override val key: SessionKey,
        val name: String,
        val machine: String,
    ) : OpenSession
}

/**
 * What the Sessions destination shows: the attached sessions by machine, the one [open], if any, the search that
 * its list shows ([query]), and the groups its list shows ([listed]: the rows the search and the collapsed sessions
 * leave, a machine with none left out).
 */
data class AttachedUiState(
    val groups: List<AttachedGroup> = emptyList(),
    val open: OpenSession? = null,
    val query: String = "",
    val listed: List<AttachedGroup> = groups,
) {
    /** Every attached session, in the order the lists show them. */
    val sessions: List<AttachedSession> get() = groups.flatMap { it.sessions }
}

/**
 * The attached sessions across machines and the session view: which session is open, which of its panes has the
 * focus (kept per session, so a trip elsewhere and back, or a new window size, finds the same pane), showing its
 * panes, each pane's chat or terminal view and its chat, Take control, Detach, Duplicate session (the copy opens in
 * control) and End session. [notice] carries what failed out of sight (an End, a Duplicate) for a snackbar.
 */
@Suppress("TooManyFunctions") // a function per thing the session view does
class SessionViewModel(
    private val graph: AppGraph,
) : ViewModel() {
    private val openKey = MutableStateFlow<SessionKey?>(null)
    private val focus = MutableStateFlow<Map<SessionKey, String>>(emptyMap())
    private val notices = MutableStateFlow<String?>(null)
    private val searched = MutableStateFlow("")
    private val connections = graph.connections
    private val creates = graph.creates

    // a Duplicate opens its copy only if the view has not moved since it began (main thread)
    private var moves = 0

    // the last name each session was seen with, for the gone state once the listing has dropped it (main thread)
    private val seen = mutableMapOf<SessionKey, AttachedSession>()

    private val listed =
        combine(
            graph.machines.machines,
            graph.pages.holding,
            connections.trees,
            connections.links,
            connections.sessionPeers,
        ) { machines, attached, trees, links, peers ->
            Listed(machines, attached, trees, links, peers)
        }

    // an open session must not wait on the store's first read
    private val collapsedOrNoneYet = graph.sessionList.collapsed.onStart { emit(emptyList()) }

    /** What the search field holds: the field gets it back at once, and the list follows. */
    var query by mutableStateOf("")
        private set

    /** The destination's state. */
    val state: StateFlow<AttachedUiState> =
        combine(
            listed,
            combine(graph.panes.live.sessions, graph.panes.live.ended, graph.pages.state, ::Triple),
            openKey,
            focus,
            combine(
                combine(
                    graph.chats.views,
                    graph.chats.chatViewItems,
                    graph.panes.claims.held,
                    creates.underWay,
                    ::Marks,
                ),
                searched,
                collapsedOrNoneYet,
                ::Triple,
            ),
        ) { listed, (streams, ended, pages), open, focus, (marks, query, collapsed) ->
            val groups = groups(listed, streams + pages.streams(), marks, seen)
            AttachedUiState(
                groups,
                open?.takeIf { it !in ended }?.let { key ->
                    val page = pages.sessions[key]
                    if (page != null) openPage(key, listed, page) else open(key, listed, groups, focus, marks.views)
                },
                query,
                groups.mapNotNull { shown(it, query, collapsed) },
            )
        }.catch { emit(AttachedUiState()) }
            .stateIn(viewModelScope, SharingStarted.Eagerly, AttachedUiState())

    /** The shown panes' states, by pane. */
    val panes = graph.panes.shown

    /** Why a pane could not be shown, by pane. */
    val paneFailures = graph.panes.failures

    /** The open chats of the panes shown in chat view, by pane. */
    val chats = graph.chats.chats

    /** What the view should say once in a snackbar, until [noticeShown]. */
    val notice: StateFlow<String?> = notices.asStateFlow()

    // the open session: live while attached (a pane of a session gone from its machine says so in its panel), gone once
    // its machine's listing has dropped it, and closed when it was let go some other way (a disconnect, or its machine
    // ended it for good)
    private fun open(
        key: SessionKey,
        listed: Listed,
        groups: List<AttachedGroup>,
        focus: Map<SessionKey, String>,
        views: Map<PaneRef, PaneView>,
    ): OpenSession? {
        val session = groups.firstOrNull { it.machineId == key.machineId }?.sessions?.firstOrNull { it.key == key }
        val tree = listed.trees[key.machineId]
        val last = seen[key]
        return when {
            session != null -> {
                val panes =
                    session.live.layout
                        ?.panes
                        .orEmpty()
                val focused = focus[key]?.takeIf { it in panes } ?: session.live.layout?.primary
                val shown = views.filterKeys { it.machineId == key.machineId && it.sessionId == key.sessionId }
                OpenSession.Live(session, focused, shown.mapKeys { it.key.paneId })
            }

            tree != null && tree.none { it.id == key.sessionId } -> {
                OpenSession.Gone(key, last?.name ?: key.sessionId, last?.machine ?: key.machineId)
            }

            else -> {
                null
            }
        }
    }

    private fun openPage(
        key: SessionKey,
        listed: Listed,
        life: PageSessionLife,
    ): OpenSession {
        val listing = listed.trees[key.machineId]?.firstOrNull { it.id == key.sessionId }
        val machine = listed.machines.firstOrNull { it.id == key.machineId }
        return OpenSession.Page(
            key,
            listing?.name ?: seen[key]?.name ?: key.sessionId,
            machine?.title ?: key.machineId,
            life,
        )
    }

    /** Opens [key]'s session view. */
    fun open(key: SessionKey) = view(key)

    /** Closes the session view: back to the list. */
    fun close() = view(null)

    /** The Sessions destination is no longer shown: a Duplicate under way leaves its copy in the list. */
    fun left() {
        moves++
    }

    private fun view(key: SessionKey?) {
        if (openKey.value == key) return
        openKey.value = key
        moves++
    }

    /** Gives [paneId] of [key] the focus. */
    fun focus(
        key: SessionKey,
        paneId: String,
    ) {
        focus.update { it + (key to paneId) }
    }

    /** Shows [pane] at [size], as its view first has room for it. */
    fun show(
        pane: PaneRef,
        size: PaneSize,
    ) = graph.panes.show(pane, size)

    /** Tries [pane] again at [size], after it could not be shown: its machine is listed afresh first. */
    fun retry(
        pane: PaneRef,
        size: PaneSize,
    ) = graph.panes.retry(pane, size)

    /** Shows [pane] as [view]: its chat, or its terminal until the pane's next conversation. */
    fun pickView(
        pane: PaneRef,
        view: PaneView,
    ) = graph.chats.pick(pane, view)

    /** Shows [key]'s panes running an agent as a chat ([on]) or as their terminal: the session's own choice. */
    fun setChatView(
        key: SessionKey,
        on: Boolean,
    ) = graph.chats.setChatView(key, on)

    /** Brings [pane]'s chat, if it shows one, to its newest row and the card it waits on (a notification's tap). */
    fun reveal(pane: PaneRef) = graph.chats.reveal(pane)

    /** Tries [pane] again at once (a tap on its reconnecting panel or its waiting cover). */
    fun retryNow(pane: PaneRef) = graph.panes.retryNow(pane)

    /** Take control of [pane]. */
    fun takeLead(pane: PaneRef) = graph.panes.takeLead(pane)

    /** Detaches [key]: it goes on running there, and its view closes. A page session is left as [leavePage] does. */
    fun detach(key: SessionKey) {
        if (key in graph.pages.state.value.sessions) return leavePage(key)
        if (openKey.value == key) view(null)
        connections.detach(key.machineId, key.sessionId)
    }

    /** Leaves the page session [key], which stays on its machine, and closes its view. */
    fun leavePage(key: SessionKey) {
        if (openKey.value == key) view(null)
        graph.pages.leave(key)
    }

    /** Ends [key] on its machine, with no undo (the view confirms first); its view closes once it has. */
    fun end(key: SessionKey) {
        viewModelScope.launch {
            try {
                connections.endSession(key.machineId, key.sessionId)
                if (openKey.value == key) view(null)
                graph.pages.leave(key)
            } catch (error: MobileException) {
                notices.value = error.reason()
            }
        }
    }

    /**
     * Duplicates [key] on its machine and opens the copy in control (its pane attaching rather than offering Take
     * control), unless the view moved on meanwhile (another session, the list, another destination): the copy then
     * stays attached in the list.
     */
    fun duplicate(key: SessionKey) {
        val create = Create(key.machineId, key.sessionId)
        if (!creates.begin(create)) return
        val at = moves
        viewModelScope.launch {
            try {
                val copy = SessionKey(key.machineId, connections.duplicateSession(key.machineId, key.sessionId).id)
                connections.attach(copy.machineId, copy.sessionId)
                if (moves == at) {
                    graph.panes.claims.claim(copy)
                    view(copy)
                }
            } catch (error: MobileException) {
                notices.value = error.reason()
            } finally {
                creates.end(create)
            }
        }
    }

    /**
     * Opens [key], the session a session link tapped in the open session names, attaching it first when it is not,
     * unless the view moved on meanwhile: it then stays attached in the list. A page session opens its page. A session
     * the core does not attach (an ended one) is a [notice]; an attached one opens as it is, ended or not.
     */
    fun openLinked(key: SessionKey) {
        val listed = connections.trees.value[key.machineId]?.firstOrNull { it.id == key.sessionId }
        if (listed?.page != null) {
            graph.pages.open(key)
            view(key)
            return
        }
        if (key.sessionId in connections.attached.value[key.machineId].orEmpty()) {
            view(key)
            return
        }
        val at = moves
        viewModelScope.launch {
            try {
                connections.attach(key.machineId, key.sessionId)
                if (moves == at) view(key)
            } catch (error: MobileException) {
                notices.value = error.reason()
            }
        }
    }

    /** Narrows the list to the sessions [text] finds (a blank text shows them all). */
    fun search(text: String) {
        query = text
        searched.value = text
    }

    /** Hides [key]'s companions ([collapsed]) or shows them again, on this list and its machine's. */
    fun collapse(
        key: SessionKey,
        collapsed: Boolean,
    ) {
        viewModelScope.launch { graph.sessionList.collapse(key, collapsed) }
    }

    // the group's rows the search and the collapsed sessions leave; none left leaves the machine out
    private fun shown(
        group: AttachedGroup,
        query: String,
        collapsed: List<CollapsedSession>,
    ): AttachedGroup? {
        val listed =
            group.sessions.map {
                ListedSession(it.key.sessionId, it.parent, it.name, it.cwd, it.context, it.status?.text)
            }
        val rows = graph.sessionList.shown(group.machineId, listed, query, collapsed)
        val byId = group.sessions.associateBy { it.key.sessionId }
        val sessions =
            rows.mapNotNull { row ->
                byId[row.id]?.copy(
                    companions = row.companions.toInt(),
                    collapsed = row.collapsed,
                    collapsible = row.collapsible,
                )
            }
        return group.copy(sessions = sessions).takeIf { sessions.isNotEmpty() }
    }

    /** The [notice] has been shown. */
    fun noticeShown() {
        notices.value = null
    }
}

// a page session has no stream: how its page stands takes the place of one
private fun PagesState.streams(): Map<SessionKey, LiveSession> =
    sessions
        .filterValues { it.held }
        .mapValues { (_, life) ->
            LiveSession(
                connection =
                    if (life ==
                        PageSessionLife.Live
                    ) {
                        StreamState.Connected
                    } else {
                        StreamState.Connecting
                    },
            )
        }

private data class Marks(
    val views: Map<PaneRef, PaneView>,
    // what each session's Chat view item reads (PaneChats.chatViewItems)
    val chatViewItems: ChatViews,
    val taking: Set<SessionKey>,
    val create: Create?,
)

/**
 * What the lists are made of: the saved machines, what is attached, each machine's listing and link, each session's
 * app.
 */
private data class Listed(
    val machines: List<StoredMachine>,
    val attached: Map<String, Set<String>>,
    val trees: Map<String, List<RemoteSession>>,
    val links: Map<String, Link>,
    val peers: Map<SessionKey, MachinePeer>,
)

// each machine's attached sessions in its listing's order by family (any it no longer lists after), remembering in
// [seen] the name each was last shown with
private fun groups(
    listed: Listed,
    live: Map<SessionKey, LiveSession>,
    marks: Marks,
    seen: MutableMap<SessionKey, AttachedSession>,
): List<AttachedGroup> =
    listed.machines.mapNotNull { machine ->
        val ids = listed.attached[machine.id].orEmpty()
        if (ids.isEmpty()) return@mapNotNull null
        val tree = listed.trees[machine.id].orEmpty()
        val names = tree.associate { it.id to it.name }
        val order =
            families(tree).flatten().filter { it.id in ids }.map { it.id to it.parent } +
                ids.filter { it !in names }.map { it to null }
        val shown = mutableMapOf<String, String>()
        val sessions =
            order.map { (id, parent) ->
                val key = SessionKey(machine.id, id)
                attached(key, machine, listed, live, seen)
                    .copy(
                        chatView = marks.chatViewItems.on(key),
                        chatViewItem = marks.chatViewItems.enabled && tree.none { it.id == id && it.page != null },
                        taking = key in marks.taking,
                        duplicating = marks.create == Create(machine.id, id),
                        canDuplicate = marks.create == null,
                        companionOf = parent?.let { shown[it] ?: names[it] ?: it },
                        nested = parent in shown,
                        parent = parent?.takeIf { it in shown },
                    ).also { shown[id] = it.name }
            }
        AttachedGroup(machine.id, machine.title, sessions)
    }

private fun attached(
    key: SessionKey,
    machine: StoredMachine,
    listed: Listed,
    live: Map<SessionKey, LiveSession>,
    seen: MutableMap<SessionKey, AttachedSession>,
): AttachedSession {
    val listing = listed.trees[machine.id]?.firstOrNull { it.id == key.sessionId }
    val stream = live[key] ?: LiveSession()
    // the stream's word wins once it has said one, a clear included; the listing's stands in until then
    val status =
        if (stream.statusSaid) {
            stream.status?.let { AgentStatus(it.status, it.color, it.shape, it.blink) }
        } else {
            listing?.status?.takeIf { it.isNotBlank() }?.let {
                AgentStatus(it, listing.statusColor, listing.statusShape, listing.statusBlink == true)
            }
        }
    return AttachedSession(
        key = key,
        machine = machine.title,
        name = listing?.name ?: seen[key]?.name ?: key.sessionId,
        context = if (stream.contextSaid) stream.context else listing?.context?.takeIf { it.isNotBlank() },
        status = status,
        link = listed.links[machine.id] ?: Link.Offline,
        live = stream,
        ended = listing?.ended == true,
        peer = listed.peers[key],
        cwd = listing?.cwd.orEmpty(),
        page = listing?.page,
    ).also { seen[key] = it }
}
