package com.nickalie.ngterm.android.data

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.keepSessionsCollapsed
import com.nickalie.ngterm.android.showSessions
import com.nickalie.ngterm.android.testStore
import com.nickalie.ngterm.core.ffi.CollapsedSession
import com.nickalie.ngterm.core.ffi.ListedSession
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.job
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import java.io.File

@RunWith(AndroidJUnit4::class)
class SessionListTest {
    @get:Rule
    val dir = TemporaryFolder()

    private val file get() = File(dir.root, "collapsed_sessions.preferences_pb")

    // a store as a process opens it: closed with its scope, as the process's end closes it
    private fun opened(scope: CoroutineScope) =
        SessionList(
            PreferenceDataStoreFactory.create(scope = scope) { file },
            ::showSessions,
            ::keepSessionsCollapsed,
        )

    @Test
    fun aCollapsedSessionStaysCollapsedAfterARestart() =
        runBlocking {
            val first = CoroutineScope(SupervisorJob() + Dispatchers.IO)
            val list = opened(first)
            list.collapse(SessionKey("m1", "s1"), collapsed = true)
            list.collapse(SessionKey("m1", "s2"), collapsed = true)
            list.collapse(SessionKey("m1", "s2"), collapsed = false)
            first.coroutineContext.job.cancelAndJoin()

            val again = opened(CoroutineScope(SupervisorJob() + Dispatchers.IO))
            assertEquals(listOf(CollapsedSession("m1", "s1")), again.collapsed.first())
        }

    @Test
    fun anUnreadableValueReadsAsNoneCollapsed() =
        runBlocking {
            val prefs = testStore(dir.root, "broken")
            prefs.edit { it[stringPreferencesKey("collapsed_sessions")] = "not json" }
            val list = SessionList(prefs, ::showSessions, ::keepSessionsCollapsed)
            assertEquals(emptyList<CollapsedSession>(), list.collapsed.first())
        }

    @Test
    fun aStoreThatCantBeReadStillTakesTheChangeForTheProcess() =
        runBlocking {
            File(dir.root, "gone.preferences_pb").writeBytes(byteArrayOf(0x7f, 0x01, 0x02, 0x03))
            val list = SessionList(testStore(dir.root, "gone"), ::showSessions, ::keepSessionsCollapsed)
            assertEquals(emptyList<CollapsedSession>(), list.collapsed.first())
            list.collapse(SessionKey("m1", "s1"), collapsed = true)
            assertEquals(listOf(CollapsedSession("m1", "s1")), list.collapsed.first())
        }

    @Test
    fun twoTogglesDuringTheFirstReadBothShow() =
        runBlocking {
            val read = CompletableDeferred<Unit>()
            val slow =
                object : DataStore<Preferences> {
                    override val data: Flow<Preferences> =
                        flow {
                            read.await()
                            emit(emptyPreferences())
                        }

                    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences) =
                        transform(emptyPreferences())
                }
            val list = SessionList(slow, ::showSessions, ::keepSessionsCollapsed)
            val toggles =
                listOf("s1", "s2").map { launch { list.collapse(SessionKey("m1", it), collapsed = true) } }
            yield()
            read.complete(Unit)
            toggles.joinAll()
            assertEquals(
                listOf(CollapsedSession("m1", "s1"), CollapsedSession("m1", "s2")),
                list.collapsed.first(),
            )
        }

    @Test
    fun theListAsksTheCoreWhatShows() {
        val list = SessionList(testStore(dir.root, "shown"), ::showSessions, ::keepSessionsCollapsed)
        val sessions =
            listOf(
                ListedSession("s1", null, "api", "/srv", null, "Working"),
                ListedSession("s2", "s1", "api review", "/srv", null, null),
            )
        val rows = list.shown("m1", sessions, "", listOf(CollapsedSession("m1", "s1")))
        assertEquals(listOf("s1"), rows.map { it.id })
        assertEquals(1u, rows.single().companions)
    }
}
