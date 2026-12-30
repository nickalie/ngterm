package com.nickalie.ngterm.android.ui.sessions

import com.nickalie.ngterm.android.data.ChatViews
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.RecentSpan
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.data.badge
import com.nickalie.ngterm.android.data.families
import com.nickalie.ngterm.android.data.offersChat
import com.nickalie.ngterm.core.ffi.CatalogState
import com.nickalie.ngterm.core.ffi.RemoteProgress
import com.nickalie.ngterm.core.ffi.RemoteSession

/** Where the far side's setup is explained: the README's section on running ngterm on a server. */
const val SERVER_SETUP_URL = "https://github.com/nickalie/ngterm#a-server-without-a-display"

// the CLI every remote call runs (ngterm-core's REMOTE_CLI)
private const val REMOTE_CLI = "ngtermctl"

/**
 * Whether [reason] is the far shell saying it has no `ngtermctl` (`/bin/sh: 1: ngtermctl: not found`, bash's
 * `command not found`, env's `No such file or directory`): the core passes the shell's own words on.
 */
fun isMissingCli(reason: String): Boolean {
    val text = reason.lowercase()
    return REMOTE_CLI in text && ("not found" in text || "no such file" in text)
}

/**
 * A session as the list shows it: the session, its parent's name when it is a companion, what is under way, whether its
 * panes running an agent show as a chat ([chatView]: off while Settings' is, else its own choice; off too while one of
 * its panes shows the terminal picked for it, as the session's other menus read it), whether its menu shows Chat view
 * ([chatViewItem]: Settings' is on), whether Duplicate takes a tap ([canDuplicate]: not while a create is under way),
 * the app without a chat view it is a session of ([noChatOn], its badge word; `null` when its app has one), that app's
 * badge word when the machine's own app is another ([peer]: an agterm session beside ngterm's on a machine that runs
 * both), how many sessions the list holds under it ([companions]), whether they are hidden ([collapsed]) and whether
 * its row offers to hide or show them ([collapsible]: not while a search match among them holds them open), and what
 * its program shows of its work while it is attached ([progress]).
 */
data class SessionLine(
    val session: RemoteSession,
    val companionOf: String?,
    val attached: Boolean,
    val ending: Boolean,
    val chatView: Boolean = ChatViews().enabled,
    val chatViewItem: Boolean = true,
    val duplicating: Boolean = false,
    val canDuplicate: Boolean = true,
    val noChatOn: String? = null,
    val peer: String? = null,
    val companions: Int = 0,
    val collapsed: Boolean = false,
    val collapsible: Boolean = false,
    val progress: RemoteProgress? = null,
)

/**
 * Whether the session shows a terminal this app can attach: a page row does not, nor an ended session unless its
 * server scratch still runs, which it then shows.
 */
val RemoteSession.attachable: Boolean get() = page == null && (!ended || scratch != null)

/** What the body of a machine's sessions screen is, by its link and its listing. */
sealed interface SessionsBody {
    /** Connecting, or waiting for the host-key answer the sheet over the app asks for. */
    data object Connecting : SessionsBody

    /** Connected; the first listing is on its way. */
    data object Reading : SessionsBody

    /** Not connected and not trying; [deviceOffline] when the device has no network either. */
    data class NotConnected(
        val deviceOffline: Boolean,
    ) : SessionsBody

    /** The connection dropped; the core tries again at [retryAt]. */
    data class Reconnecting(
        val retryAt: Long,
    ) : SessionsBody

    /** The machine can't be reached, for [reason]. */
    data class Unreachable(
        val reason: String,
    ) : SessionsBody

    /** The machine's host key changed: nothing connects until it is reviewed. */
    data object HostKeyChanged : SessionsBody

    /** The machine has no `ngtermctl` on the PATH of ssh logins. */
    data class MissingCli(
        val reason: String,
    ) : SessionsBody

    /** The sessions could not be listed, for [reason], and there is no earlier listing. */
    data class ListFailed(
        val reason: String,
    ) : SessionsBody

    /** The machine has no sessions. [failure] is why the last refresh failed, if it did. */
    data class Empty(
        val failure: String?,
    ) : SessionsBody

    /** The search for [query] finds no session. [failure] is why the last refresh failed, if it did. */
    data class NoMatch(
        val query: String,
        val failure: String?,
    ) : SessionsBody

    /**
     * No session is busy, waits or changed within [recent]. Not [timed]: the machine doesn't say when its sessions
     * changed. [failure] is why the last refresh failed, if it did.
     */
    data class NoneRecent(
        val recent: RecentSpan,
        val timed: Boolean,
        val failure: String?,
    ) : SessionsBody

    /**
     * The sessions, by family (a parent, then its companions right under it), in the machine's order of parents: the
     * families with a session this app has [attached], then the others: the top-level sessions' ([topLevel], in no
     * workspace) and the rest ([others]). [failure] is why the last refresh failed, if it did (the list is the one
     * before). The search and the collapsed sessions leave out what they hide.
     */
    data class Sessions(
        val attached: List<SessionLine>,
        val topLevel: List<SessionLine>,
        val others: List<SessionLine>,
        val failure: String?,
    ) : SessionsBody
}

/** The body for these [MachineSessions]. */
fun MachineSessions.body(): SessionsBody =
    when (link) {
        Link.Connected -> listingBody()

        Link.Offline -> SessionsBody.NotConnected(deviceOffline = offline)

        // a host key question and a sign-in are sheets over the app while the connect waits
        Link.Connecting, is Link.HostKeyUnknown, is Link.SignIn -> SessionsBody.Connecting

        is Link.Reconnecting -> SessionsBody.Reconnecting(link.retryAt)

        is Link.Unreachable -> SessionsBody.Unreachable(link.reason)

        is Link.HostKeyChanged -> SessionsBody.HostKeyChanged
    }

private fun MachineSessions.listingBody(): SessionsBody {
    val listed = sessions
    return when {
        listed == null && failure != null && isMissingCli(failure) -> SessionsBody.MissingCli(failure)
        listed == null && failure != null -> SessionsBody.ListFailed(failure)
        listed == null -> SessionsBody.Reading
        listed.isEmpty() -> SessionsBody.Empty(failure)
        else -> lines(listed)
    }
}

private fun MachineSessions.lines(listed: List<RemoteSession>): SessionsBody {
    val names = listed.associate { it.id to it.name }
    val rows = shown?.associateBy { it.id }
    val line = { session: RemoteSession ->
        val row = rows?.get(session.id)
        // a machine whose own app is another than ngterm has only that app's sessions
        val app = sessionPeers[session.id] ?: peer?.takeIf { it.foreign }
        SessionLine(
            session = session,
            companionOf = session.parent?.let { names[it] ?: it },
            attached = session.id in attached,
            ending = session.id in ending,
            chatView = chatViews.on(SessionKey(machine.id, session.id)),
            chatViewItem = chatViews.enabled,
            duplicating = session.id == duplicating,
            canDuplicate = !creating,
            noChatOn = app?.takeUnless { it.offersChat }?.badge,
            // the machine's own badge, in the top row, already says it when every session is that app's
            peer = app?.takeIf { it.foreign && peer?.foreign != true }?.badge,
            companions = row?.companions?.toInt() ?: 0,
            collapsed = row?.collapsed == true,
            collapsible = row?.collapsible == true,
            progress = progress[session.id],
        )
    }
    // a hidden companion still puts its family under Attached; the search keeps a match's parents
    val (mine, others) = families(listed).partition { family -> family.any { it.id in attached } }
    val kept = { part: List<List<RemoteSession>> ->
        part.flatten().filter { rows == null || it.id in rows }.map(line)
    }
    val (top, rest) = others.partition { it.first().workspaceRoot }
    val (keptMine, keptTop, keptRest) = Triple(kept(mine), kept(top), kept(rest))
    if (keptMine.isEmpty() && keptTop.isEmpty() && keptRest.isEmpty()) {
        return if (query.isBlank() && recent != RecentSpan.All) {
            // a catalog on its way has not said yet what the machine tells
            val timed = catalog == CatalogState.Connecting || listed.any { it.statusTimed }
            SessionsBody.NoneRecent(recent, timed, failure)
        } else {
            SessionsBody.NoMatch(query, failure)
        }
    }
    return SessionsBody.Sessions(attached = keptMine, topLevel = keptTop, others = keptRest, failure = failure)
}

/** What a machine's sessions screen does, as [SessionsViewModel] and the route do it. */
data class SessionActions(
    val onBack: () -> Unit,
    val onNewSession: () -> Unit,
    val onRefresh: () -> Unit,
    val onConnect: () -> Unit,
    val onReviewHostKey: () -> Unit,
    val onOpenReadme: () -> Unit,
    val onOpen: (String) -> Unit,
    val onDetach: (String) -> Unit,
    val onEnd: (String) -> Unit,
    val onChatView: (String, Boolean) -> Unit = { _, _ -> },
    val onNewNamedSession: () -> Unit = {},
    val onDuplicate: (String) -> Unit = {},
    val onRename: (String) -> Unit = {},
    val onSearch: (String) -> Unit = {},
    val onCollapse: (String, Boolean) -> Unit = { _, _ -> },
    val onRecent: (RecentSpan) -> Unit = {},
    val onQuestion: (String) -> Unit = {},
)
