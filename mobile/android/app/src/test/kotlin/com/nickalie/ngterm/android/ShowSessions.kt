package com.nickalie.ngterm.android

import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.ListedSession
import com.nickalie.ngterm.core.ffi.ShownSession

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
): List<ShownSession> {
    val closed = collapsed.filter { it.machineId == machineId }.mapTo(mutableSetOf()) { it.sessionId }
    val byId = sessions.associateBy { it.id }
    val terms = query.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }

    fun ancestors(session: ListedSession): List<ListedSession> =
        generateSequence(session.parent?.let(byId::get)) { it.parent?.let(byId::get) }.toList()

    fun matches(session: ListedSession): Boolean {
        val fields = listOfNotNull(session.name, session.cwd, session.context, session.status).map { it.lowercase() }
        return terms.all { term -> fields.any { term in it } }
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

/** The core's `keep_collapsed` for the app's tests: [kept] without [session], then with it last when [collapsed]. */
fun keepSessionsCollapsed(
    kept: List<CollapsedSession>,
    session: CollapsedSession,
    collapsed: Boolean,
): List<CollapsedSession> = kept.filter { it != session } + listOfNotNull(session.takeIf { collapsed })
