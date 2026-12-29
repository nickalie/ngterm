package com.nickalie.ngterm.android.data

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.ListedSession
import com.nickalie.ngterm.core.ffi.MachineSessions
import com.nickalie.ngterm.core.ffi.RemoteSession
import com.nickalie.ngterm.core.ffi.ShownSession
import com.nickalie.ngterm.core.ffi.WaitingSession
import com.nickalie.ngterm.core.ffi.keepCollapsed
import com.nickalie.ngterm.core.ffi.shownSessions
import com.nickalie.ngterm.core.ffi.waitingSessions
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.IOException

/**
 * The core's `shown_sessions`: the rows a machine's list shows for a query with some sessions collapsed, and only the
 * recent ones when it is given a time.
 */
typealias ShowSessions = (String, List<ListedSession>, String, List<CollapsedSession>, Long?) -> List<ShownSession>

/** The core's `waiting_sessions`: the sessions of all machines that wait for the user. */
typealias WaitingOf = (List<MachineSessions>) -> List<WaitingSession>

/** How far back a machine's list goes: every session, or those busy, waiting or changed in the last minutes. */
@Suppress("MagicNumber") // the entries' minutes, which their names say
enum class RecentSpan(
    val minutes: Int?,
) {
    All(null),
    Minutes5(5),
    Minutes15(15),
    Hour(60),
    ;

    /** The time a session must have changed at or after, at [now] (epoch milliseconds); `null` for every session. */
    fun since(now: Long): Long? = minutes?.let { now - it * MINUTE_MS }

    private companion object {
        const val MINUTE_MS = 60_000L
    }
}

/** The core's `keep_collapsed`: what is kept after a session is collapsed or opened again. */
typealias KeepCollapsed = (List<CollapsedSession>, CollapsedSession, Boolean) -> List<CollapsedSession>

/**
 * What the session lists show: the rows a search and the collapsed sessions leave ([shown], the core's search through
 * [show], over the status word the row shows: [word] gives it for the origin's name), and the sessions the user
 * collapsed, on either list, kept in [store] (Preferences DataStore) across restarts; the core says what stays after a
 * change ([keep]: the newest ones). An unreadable store (or a value in it) reads as none collapsed, so every family
 * shows open; a change the store can't take still holds until the process ends. [show] and [keep] are the native
 * library's; the JVM tests pass stand-ins.
 */
class SessionList(
    private val store: DataStore<Preferences>,
    private val word: (String) -> String,
    private val show: ShowSessions = ::shownSessions,
    private val keep: KeepCollapsed = ::keepCollapsed,
    private val waitingOf: WaitingOf = ::waitingSessions,
    private val now: () -> Long = System::currentTimeMillis,
) {
    private val span = MutableStateFlow(RecentSpan.All)

    /** How far back the machines' lists go, until the process ends. */
    val recent: StateFlow<RecentSpan> = span.asStateFlow()

    /** Shows only the sessions of [recent]. */
    fun showRecent(recent: RecentSpan) {
        span.value = recent
    }

    /** The sessions on [machines] that wait for the user, in the order of the machines and of their lists. */
    fun waiting(machines: List<MachineSessions>): List<WaitingSession> = waitingOf(machines)

    /** The ids of those of one machine's [sessions] that wait for the user. */
    fun waiting(sessions: Iterable<RemoteSession>): Set<String> =
        waiting(listOf(MachineSessions("", "", sessions.toList()))).mapTo(mutableSetOf()) { it.session.id }

    private val stored: Flow<List<CollapsedSession>> =
        store.data
            .map { decode(it[COLLAPSED]) }
            .catch { emit(emptyList()) }

    // this process's changes, ahead of the store's write (and in place of one that failed)
    private val changed = MutableStateFlow<List<CollapsedSession>?>(null)

    /** The collapsed sessions, oldest first. */
    val collapsed: Flow<List<CollapsedSession>> = combine(stored, changed) { stored, changed -> changed ?: stored }

    /**
     * The rows of [sessions] (a list on [machineId], each status as its origin names it) that show for [query] with the
     * [collapsed] sessions closed, and only those of [recent]. The search reads the status word the row shows, not the
     * origin's name for it.
     */
    fun shown(
        machineId: String,
        sessions: List<ListedSession>,
        query: String,
        collapsed: List<CollapsedSession>,
        recent: RecentSpan = RecentSpan.All,
    ): List<ShownSession> =
        show(
            machineId,
            sessions.map { it.copy(status = it.status?.let(word)) },
            query.wellFormed(),
            collapsed,
            recent.since(now()),
        )

    /** Collapses [key] or opens it again: the lists follow at once, and the store keeps it when it can. */
    suspend fun collapse(
        key: SessionKey,
        collapsed: Boolean,
    ) {
        // read before the update, so a second toggle in the meantime can't lose this one
        val current = changed.value ?: stored.first()
        changed.update { keep(it ?: current, key.collapsed, collapsed) }
        try {
            store.edit { prefs ->
                prefs[COLLAPSED] = encode(keep(decode(prefs[COLLAPSED]), key.collapsed, collapsed))
            }
        } catch (_: IOException) {
            // the store can't be written: the change holds over what it reads until the app's process ends
        }
    }

    internal companion object {
        private val COLLAPSED = stringPreferencesKey("collapsed_sessions")

        fun decode(text: String?): List<CollapsedSession> {
            if (text == null) return emptyList()
            return try {
                val array = JSONArray(text)
                List(array.length()) { index ->
                    val item = array.getJSONObject(index)
                    CollapsedSession(item.getString("machine"), item.getString("session"))
                }
            } catch (_: JSONException) {
                emptyList()
            }
        }

        fun encode(sessions: List<CollapsedSession>): String =
            JSONArray(
                sessions.map { JSONObject().put("machine", it.machineId).put("session", it.sessionId) },
            ).toString()
    }
}

/** The session as the core's collapse calls name it. */
val SessionKey.collapsed: CollapsedSession get() = CollapsedSession(machineId, sessionId)

/** The session as the search and the recent filter read it, under its parent; [waits]: it waits for the user. */
fun RemoteSession.listed(waits: Boolean): ListedSession =
    ListedSession(id, parent, name, cwd, context, status, statusSinceMs, waits)
