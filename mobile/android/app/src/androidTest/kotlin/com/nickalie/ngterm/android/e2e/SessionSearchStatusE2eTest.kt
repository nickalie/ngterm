package com.nickalie.ngterm.android.e2e

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.STATUS
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.attach
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitList
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.companions
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.leaveTheSession
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.makeTheFamily
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.others
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.searchFinds
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.toSessions
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The search finds a session by the status word its row shows ("Working" for an agent that is active), on a machine's
 * sessions list and under Sessions, case aside. The search words include the run's own word too, as each word must
 * match: the status alone would also find the sessions of other runs on the machine.
 *
 * The family is made on the machine with its own `ngtermctl`. Against a real ngterm machine, as [SessionLinkDriver]
 * says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class SessionSearchStatusE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun theSearchFindsTheStatusWordTheRowShows() =
        with(driver) {
            openANewSession(session)
            makeTheFamily()
            leaveTheSession()
            val working = companions[WORKING]
            awaitList(listOf(session, working), emptyList())
            val status = "${STATUS.uppercase()} ${session.substringAfterLast('-')}"
            searchFinds(status, listOf(session, working), companions - working + others, "status-machine")

            attach(companions[0])
            attach(working)
            toSessions()
            awaitList(listOf(session, companions[0], working), emptyList())
            searchFinds(status, listOf(session, working), listOf(companions[0]), "status-sessions")
        }

    private companion object {
        /** The index of the companion with the active status. */
        const val WORKING = 4
    }
}
