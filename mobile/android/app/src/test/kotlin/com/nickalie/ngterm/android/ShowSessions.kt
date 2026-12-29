package com.nickalie.ngterm.android

import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.ListedSession
import com.nickalie.ngterm.core.ffi.MachineSessions
import com.nickalie.ngterm.core.ffi.ShownSession
import com.nickalie.ngterm.core.ffi.WaitingSession

/**
 * The core's `shown_sessions` for the app's tests, which run without the native library: every word of [query] in the
 * session's name, directory, context or status (case does not count), a match keeping its parents; a collapsed
 * session hides what is under it unless a search match there holds it open. No loops of parents: the core's tests
 * cover those.
 */
fun showSessions(
    machineId: String,
    sessions: List<ListedSession>,
    query: String,
    collapsed: List<CollapsedSession>,
    recentSince: Long? = null,
): List<ShownSession> {
    val closed = collapsed.filter { it.machineId == machineId }.mapTo(mutableSetOf()) { it.sessionId }
    val byId = sessions.associateBy { it.id }
    val terms = query.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }

    fun ancestors(session: ListedSession): List<ListedSession> =
        generateSequence(session.parent?.let(byId::get)) { it.parent?.let(byId::get) }.toList()

    fun matches(session: ListedSession): Boolean {
        val fields = listOfNotNull(session.name, session.cwd, session.context, session.status).map { it.lowercase() }
        return session.isRecent(recentSince) && terms.all { term -> fields.any { term in it } }
    }
    val matched = sessions.filter(::matches).mapTo(mutableSetOf()) { it.id }
    val companions = sessions.flatMap(::ancestors).groupingBy { it.id }.eachCount()
    val holdsMatch = sessions.filter { it.id in matched }.flatMap(::ancestors).mapTo(mutableSetOf()) { it.id }
    val heldOpen = { id: String -> terms.isNotEmpty() && id in holdsMatch }
    val closedAt = { id: String -> (companions[id] ?: 0) > 0 && id in closed && !heldOpen(id) }
    return sessions
        .filter { it.id in matched || it.id in holdsMatch }
        .filter { session -> ancestors(session).none { closedAt(it.id) } }
        .map {
            val count = companions[it.id] ?: 0
            ShownSession(it.id, count.toUInt(), closedAt(it.id), count > 0 && !heldOpen(it.id))
        }
}

private fun ListedSession.isRecent(since: Long?) =
    since == null || waits || status != null || (statusSinceMs ?: Long.MIN_VALUE) >= since

/** The core's `waiting_sessions` for the app's tests: every live session that is blocked or holds a question. */
fun waitingOn(machines: List<MachineSessions>): List<WaitingSession> =
    machines.flatMap { machine ->
        val names = machine.sessions.associate { it.id to it.name }
        val windows =
            machine.sessions
                .mapNotNull { it.windowId }
                .toSet()
        machine.sessions
            .filter { !it.ended && (it.question != null || it.status == "blocked") }
            .map { session ->
                WaitingSession(
                    machine.machineId,
                    machine.machineLabel,
                    session,
                    session.parent?.let(names::get),
                    session.windowName.takeIf { session.windowId != null && windows.size > 1 },
                )
            }
    }

/** The core's `keep_collapsed` for the app's tests: [kept] without [session], then with it last when [collapsed]. */
fun keepSessionsCollapsed(
    kept: List<CollapsedSession>,
    session: CollapsedSession,
    collapsed: Boolean,
): List<CollapsedSession> = kept.filter { it != session } + listOfNotNull(session.takeIf { collapsed })
