package com.nickalie.ngterm.android.ui.sessions

import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.RecentSpan
import com.nickalie.ngterm.android.ui.components.EmptyState
import com.nickalie.ngterm.android.ui.components.PanelAction
import com.nickalie.ngterm.android.ui.components.label
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

// a search that finds nothing: what was looked for and the way back to the whole list
@Composable
internal fun NoMatch(
    state: MachineSessions,
    body: SessionsBody.NoMatch,
    actions: SessionActions,
    modifier: Modifier = Modifier,
) = NothingShown(state, body.failure, actions, modifier) { panel ->
    EmptyState(
        icon = R.drawable.ic_search,
        title = stringResource(R.string.search_no_match_title, body.query.trim()),
        body = stringResource(R.string.search_no_match_body),
        action = PanelAction(stringResource(R.string.search_clear), onClick = { actions.onSearch("") }),
        modifier = panel,
    )
}

// nothing recent: how far back the list goes and the way back to the whole list
@Composable
internal fun NoneRecent(
    state: MachineSessions,
    body: SessionsBody.NoneRecent,
    actions: SessionActions,
    modifier: Modifier = Modifier,
) = NothingShown(state, body.failure, actions, modifier) { panel ->
    EmptyState(
        icon = R.drawable.ic_sessions,
        title = stringResource(R.string.recent_none_title),
        body =
            if (body.timed) {
                stringResource(R.string.recent_none_body, stringResource(body.recent.label))
            } else {
                stringResource(R.string.recent_none_untimed)
            },
        action = PanelAction(stringResource(R.string.recent_all), onClick = { actions.onRecent(RecentSpan.All) }),
        modifier = panel,
    )
}

// a filter that leaves no row: its [panel] under what the banners say, laid out as the empty state is
@Composable
private fun NothingShown(
    state: MachineSessions,
    failure: String?,
    actions: SessionActions,
    modifier: Modifier = Modifier,
    panel: @Composable (Modifier) -> Unit,
) {
    val spacing = NgtermTheme.spacing
    BoxWithConstraints(modifier.fillMaxSize()) {
        val window = maxHeight
        Column(
            modifier =
                Modifier
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .heightIn(min = window)
                    .padding(horizontal = gutter(), vertical = spacing.sm),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Banners(state, failure, actions.onRefresh, Modifier.widthIn(max = spacing.readableWidth))
            Spacer(Modifier.weight(1f))
            panel(Modifier.heightIn(max = window))
            Spacer(Modifier.weight(1f))
        }
    }
}
