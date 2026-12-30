package com.nickalie.ngterm.android.ui.page

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.PageSessionLife
import com.nickalie.ngterm.android.data.sentence
import com.nickalie.ngterm.android.ui.components.EmptyState
import com.nickalie.ngterm.android.ui.components.ErrorState
import com.nickalie.ngterm.android.ui.components.PanelAction
import com.nickalie.ngterm.android.ui.session.OpenSession
import com.nickalie.ngterm.android.ui.session.Opening

/**
 * A page session, which has no terminal: its page over the whole view. The page comes from the machine first. When its
 * connection goes, the page stays as it is and says so until the core has it back. A machine that refuses it says why,
 * with Retry, and one that ended says so. Close leaves the session, which stays on its machine.
 */
@Composable
fun PageSessionView(
    open: OpenSession.Page,
    pages: ShownPages,
    modifier: Modifier = Modifier,
) {
    val leave = { pages.actions.onLeave(open.key) }
    Box(
        modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.surfaceContainer)
            .safeDrawingPadding()
            .background(MaterialTheme.colorScheme.background),
        contentAlignment = Alignment.Center,
    ) {
        when (val life = open.life) {
            is PageSessionLife.Failed -> {
                ErrorState(
                    title = stringResource(R.string.page_session_failed, open.name),
                    body = sentence(life.reason),
                    action =
                        PanelAction(
                            stringResource(R.string.action_retry),
                            onClick = { pages.actions.onOpen(open.key) },
                        ),
                    secondary = PanelAction(stringResource(R.string.session_close), onClick = leave),
                )
            }

            PageSessionLife.Gone -> {
                EmptyState(
                    icon = R.drawable.ic_tool_read,
                    title = stringResource(R.string.session_gone_title, open.name),
                    body = stringResource(R.string.session_gone_body, open.machine),
                    action = PanelAction(stringResource(R.string.session_close), onClick = leave),
                )
            }

            PageSessionLife.Live, PageSessionLife.Opening, PageSessionLife.Reconnecting -> {
                val page = pages.state.of(open.key)
                if (page != null) {
                    PageCover(
                        page,
                        pages.actions,
                        reconnecting = open.machine.takeIf { life == PageSessionLife.Reconnecting },
                    )
                } else {
                    Opening(
                        stringResource(R.string.session_opening, open.name),
                        note = stringResource(R.string.page_session_opening, open.machine),
                    )
                }
            }
        }
    }
}
