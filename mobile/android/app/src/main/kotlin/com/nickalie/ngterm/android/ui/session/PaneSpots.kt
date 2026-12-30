package com.nickalie.ngterm.android.ui.session

import com.nickalie.ngterm.android.data.PagesState
import com.nickalie.ngterm.android.ui.chat.ChatViewModel
import com.nickalie.ngterm.android.ui.chat.PaneView
import com.nickalie.ngterm.android.ui.terminal.TerminalState
import com.nickalie.ngterm.core.ffi.PaneRef

/** The session's pane [paneId] as its view places it, under what [pages] shows over it or over the session. */
internal fun AttachedSession.spot(
    paneId: String,
    panes: Map<PaneRef, TerminalState>,
    failures: Map<PaneRef, String>,
    pages: PagesState,
): PaneSpot {
    val ref = PaneRef(key.machineId, key.sessionId, paneId)
    val page = pages.over(ref)
    val underPage = page != null || pages.over(key) != null
    return PaneSpot(ref, panes[ref], live.panes[paneId], failures[ref], taking, page = page, underPage = underPage)
}

/** The spot as its view shows it: a chat in chat view, with the chat once it is open. */
internal fun PaneSpot.inView(
    view: PaneView?,
    chats: Map<PaneRef, ChatViewModel>,
): PaneSpot = if (view == PaneView.Chat) copy(chatView = true, chat = chats[ref]) else this

// whether the keys can type into the spot: it shows a terminal, not a chat or a page
private val PaneSpot.typed: Boolean get() = !chatView && page == null

/** Whether the keys type into [pane], as far as its spot says: one with no spot yet takes them. */
internal fun List<PaneSpot>.typesInto(pane: PaneRef): Boolean = none { it.ref == pane && !it.typed }

/** Whether none of the panes [visible] on screen is a terminal: the extra keys then step aside. */
internal fun List<PaneSpot>.typesNowhere(visible: List<String>): Boolean =
    visible.isNotEmpty() && none { it.ref.paneId in visible && it.typed }

/** The panes on screen: both halves of a [split], else the selected one (or the first). */
internal fun visiblePanes(
    ids: List<String>,
    focused: String?,
    split: Boolean,
): List<String> = if (split) ids else listOfNotNull(focused?.takeIf { it in ids } ?: ids.firstOrNull())
