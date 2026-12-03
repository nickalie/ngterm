package com.nickalie.ngterm.android.e2e

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.COMPANIONS
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.assertNoControl
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitList
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitRow
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.awaitShown
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.clearTheField
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.companions
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.context
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.counted
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.folder
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.hide
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.leaveTheSession
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.makeTheFamily
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.noMatchThenClear
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.others
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.search
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.searchFinds
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.show
import com.nickalie.ngterm.android.e2e.SessionSearchDriving.tapTheControl
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A machine's sessions list, searched and collapsed as a person does on a phone: the search finds a session by its
 * name, its folder and its context (its status: [SessionSearchStatusE2eTest]), and a matching companion keeps its
 * parent in view; a search that finds nothing says so and Clear search brings the list back; the chevron collapses a
 * session's companions into "N companions" and expands them; a match inside a collapsed session opens it while the
 * search holds, and Clear search closes it again.
 *
 * The family is made on the machine with its own `ngtermctl`. Against a real ngterm machine, as [SessionLinkDriver]
 * says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class SessionSearchE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun theMachineListSearchesEveryFieldAndCollapsesTheCompanions() =
        with(driver) {
            openANewSession(session)
            makeTheFamily()
            leaveTheSession()
            awaitList(listOf(session) + companions + others, emptyList())
            awaitShown(hide(session))
            screenshot("search-family")

            val (c1, c2, c3) = companions
            val c4 = companions[CONTEXT_COMPANION]
            val rest = { kept: String -> companions - kept + others }
            searchFinds(c3, listOf(session, c3), rest(c3), "search-name")
            searchFinds(folder, listOf(session, c2), rest(c2), "search-folder")
            searchFinds(context, listOf(session, c4), rest(c4), "search-context")
            noMatchThenClear("nothing-$folder", "search-no-match")
            awaitList(listOf(c1) + others, emptyList())

            tapTheControl(hide(session))
            awaitList(listOf(session) + others, companions)
            awaitShown(counted(COMPANIONS))
            awaitShown(show(session, COMPANIONS))
            screenshot("search-collapsed")
            appearance(night = true)
            awaitShown(counted(COMPANIONS))
            screenshot("search-collapsed-dark")
            appearance(night = false)
            awaitShown(counted(COMPANIONS))

            search(c3)
            awaitList(listOf(session, c3), companions - c3 + others)
            assertNoControl(session)
            screenshot("search-opens-collapsed")
            clearTheField()
            awaitList(listOf(session) + others, companions)
            awaitShown(counted(COMPANIONS))

            tapTheControl(show(session, COMPANIONS))
            awaitList(companions, emptyList())
            awaitShown(hide(session))
            awaitRow(c1)
            screenshot("search-expanded")
        }

    private companion object {
        /** The companion [SessionSearchDriving.makeTheFamily] gives the context. */
        const val CONTEXT_COMPANION = 3
    }
}
