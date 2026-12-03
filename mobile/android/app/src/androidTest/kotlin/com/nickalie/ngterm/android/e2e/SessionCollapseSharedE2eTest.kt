package com.nickalie.ngterm.android.e2e

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.COMPANIONS
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.assertNoControl
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.attach
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitList
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitShown
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.clearTheField
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.companions
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.counted
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.hide
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.leaveTheSession
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.makeTheFamily
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.noMatchThenClear
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.others
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.search
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.show
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.tapTheControl
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.toSessions
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.toTheMachine
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The Sessions destination and a machine's list share the collapsed sessions: a session collapsed on the machine's
 * list shows collapsed under Sessions with the count of its attached companions, a match there opens it while the
 * search holds, a search there that finds nothing says so, and a session expanded there shows its companions on the
 * machine's list again.
 *
 * The family is made on the machine with its own `ngtermctl`; the phone attaches the parent and two companions by
 * opening them. Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app
 * process of its own.
 */
@RunWith(AndroidJUnit4::class)
class SessionCollapseSharedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aSessionCollapsedOnTheMachineIsCollapsedUnderSessionsAndBack() =
        with(driver) {
            openANewSession(session)
            makeTheFamily()
            leaveTheSession()
            val (c1, c2) = companions
            attach(c1)
            attach(c2)

            tapTheControl(hide(session))
            awaitList(listOf(session) + others, companions)
            awaitShown(counted(COMPANIONS))

            toSessions()
            awaitList(listOf(session), listOf(c1, c2))
            awaitShown(counted(ATTACHED))
            awaitShown(show(session, ATTACHED))
            screenshot("shared-sessions-collapsed")

            search(c2)
            awaitList(listOf(session, c2), listOf(c1))
            assertNoControl(session)
            screenshot("shared-sessions-search")
            clearTheField()
            awaitList(listOf(session), listOf(c1, c2))
            awaitShown(counted(ATTACHED))
            noMatchThenClear("nothing-$c2", "shared-sessions-no-match")
            awaitShown(counted(ATTACHED))

            tapTheControl(show(session, ATTACHED))
            awaitList(listOf(session, c1, c2), emptyList())
            screenshot("shared-sessions-expanded")

            toTheMachine()
            awaitList(listOf(session) + companions, emptyList())
            awaitShown(hide(session))
            screenshot("shared-machine-expanded")
        }

    private companion object {
        /** The companions the phone attached. */
        const val ATTACHED = 2
    }
}
