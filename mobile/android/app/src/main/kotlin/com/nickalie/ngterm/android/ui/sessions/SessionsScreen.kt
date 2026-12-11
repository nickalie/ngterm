package com.nickalie.ngterm.android.ui.sessions

import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.badge
import com.nickalie.ngterm.android.ui.NavLayout
import com.nickalie.ngterm.android.ui.components.ConfirmDialog
import com.nickalie.ngterm.android.ui.components.EmptyState
import com.nickalie.ngterm.android.ui.components.ErrorState
import com.nickalie.ngterm.android.ui.components.OfflineState
import com.nickalie.ngterm.android.ui.components.PanelAction
import com.nickalie.ngterm.android.ui.components.PeerBadge
import com.nickalie.ngterm.android.ui.components.SectionHeader
import com.nickalie.ngterm.android.ui.components.SessionSearchField
import com.nickalie.ngterm.android.ui.currentNavLayout
import com.nickalie.ngterm.android.ui.machines.countdown
import com.nickalie.ngterm.android.ui.session.EndSessionDialog
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

/**
 * A machine's sessions: a top row with Back, the machine's name (with its app's [PeerBadge] when that isn't ngterm)
 * and address, and New session; then, while the machine lists sessions, the search over them; then the sessions this
 * app has attached and the others the machine runs, companions under their parents (a collapsed parent hides them),
 * with pull to refresh; a search that finds none says so and offers Clear search. Instead of
 * the list it shows what the machine's link or listing calls for ([SessionsBody]), always with the one action that
 * moves on: Connect, Retry, Review, New session, or the README when the machine has no `ngtermctl`. [now] is the clock
 * a reconnect's countdown counts against.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SessionsScreen(
    state: MachineSessions,
    actions: SessionActions,
    now: () -> Long,
    modifier: Modifier = Modifier,
    starting: Boolean = false,
) {
    val connected = state.link == Link.Connected
    // the session whose End waits for its confirmation
    var confirming by rememberSaveable { mutableStateOf<String?>(null) }
    val asking = { id: String -> confirming = id }
    val body = state.body()
    Column(modifier = modifier.fillMaxSize().safeDrawingPadding()) {
        TopRow(state, actions, newSession = connected, starting = starting)
        if (body is SessionsBody.Sessions || body is SessionsBody.NoMatch) {
            SessionSearchField(
                query = state.query,
                onQuery = actions.onSearch,
                modifier =
                    Modifier
                        .align(Alignment.CenterHorizontally)
                        .widthIn(max = NgtermTheme.spacing.readableWidth)
                        .fillMaxWidth()
                        .padding(horizontal = gutter(), vertical = NgtermTheme.spacing.xs),
            )
        }
        PullToRefreshBox(
            isRefreshing = state.refreshing,
            onRefresh = if (connected) actions.onRefresh else actions.onConnect,
            modifier = Modifier.weight(1f).fillMaxWidth(),
            contentAlignment = Alignment.Center,
        ) {
            Body(state, body, actions, asking, now, starting)
        }
        state.sessions?.firstOrNull { it.id == confirming }?.let { session ->
            EndSessionDialog(
                name = session.name,
                machine = state.machine.title,
                onConfirm = {
                    confirming = null
                    actions.onEnd(session.id)
                },
                onDismiss = { confirming = null },
            )
        }
    }
}

@Composable
private fun TopRow(
    state: MachineSessions,
    actions: SessionActions,
    newSession: Boolean,
    starting: Boolean,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(min = spacing.touchTarget + spacing.sm)
                .padding(horizontal = spacing.xs),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = actions.onBack) {
            Icon(painterResource(R.drawable.ic_back), contentDescription = stringResource(R.string.action_back))
        }
        Column(Modifier.weight(1f).padding(horizontal = spacing.xs)) {
            Text(
                text = state.machine.title,
                style = MaterialTheme.typography.titleLarge,
                color = MaterialTheme.colorScheme.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.semantics { heading() },
            )
            Text(
                text = state.machine.address,
                style = NgtermTheme.mono.small,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                // compared character by character: it wraps at a large font scale rather than losing its end
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        state.peer?.takeIf { it.foreign }?.let { PeerBadge(it.badge, note = it.note) }
        if (newSession) {
            NewSessionButton(starting, !starting && !state.creating, actions.onNewSession, actions.onNewNamedSession)
        }
    }
}

// not a TextButton: that takes no long press, which opens the named dialog
@Composable
private fun NewSessionButton(
    starting: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = ButtonDefaults.textButtonColors()
    val content = if (enabled) colors.contentColor else colors.disabledContentColor
    Row(
        modifier =
            modifier
                .minimumInteractiveComponentSize()
                .heightIn(min = ButtonDefaults.MinHeight)
                .clip(ButtonDefaults.textShape)
                .combinedClickable(
                    enabled = enabled,
                    role = Role.Button,
                    onLongClickLabel = stringResource(R.string.new_session_named),
                    onLongClick = onLongClick,
                    onClick = onClick,
                ).padding(ButtonDefaults.TextButtonContentPadding),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm),
    ) {
        if (starting) {
            CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
        } else {
            Icon(
                painterResource(R.drawable.ic_add),
                contentDescription = null,
                tint = content,
                modifier = Modifier.size(18.dp),
            )
        }
        Text(
            text = stringResource(if (starting) R.string.new_session_creating else R.string.machine_sessions_new),
            style = MaterialTheme.typography.labelLarge,
            color = content,
            maxLines = 1,
        )
    }
}

@Composable
private fun Body(
    state: MachineSessions,
    body: SessionsBody,
    actions: SessionActions,
    onAskEnd: (String) -> Unit,
    now: () -> Long,
    starting: Boolean,
) {
    val name = state.machine.title
    when (body) {
        SessionsBody.Connecting -> Waiting(stringResource(R.string.machine_sessions_connecting, name))
        SessionsBody.Reading -> Waiting(stringResource(R.string.machine_sessions_reading, name))
        is SessionsBody.Sessions -> Listing(state, body, actions, onAskEnd)
        is SessionsBody.NoMatch -> NoMatch(state, body, actions)
        is SessionsBody.Empty -> Empty(state, body.failure, actions, starting)
        else -> Problem(name, body, actions, now)
    }
}

@Composable
private fun Waiting(
    label: String,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier = modifier.padding(NgtermTheme.spacing.xl),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.lg),
    ) {
        CircularProgressIndicator()
        Text(
            text = label,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier =
                Modifier.semantics {
                    contentDescription = label
                    liveRegion = LiveRegionMode.Polite
                },
        )
    }
}

// no sessions: the invitation to start one, centered under what the banners say; the two scroll as one when they are
// taller than the window (a long hint at a large font scale), and the scroller lets pull to refresh work
@Composable
private fun Empty(
    state: MachineSessions,
    failure: String?,
    actions: SessionActions,
    starting: Boolean,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    val name = state.machine.title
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
            val wide = Modifier.widthIn(max = spacing.readableWidth)
            Banners(state, failure, actions.onRefresh, wide)
            Spacer(Modifier.weight(1f))
            EmptyState(
                icon = R.drawable.ic_sessions,
                title = stringResource(R.string.machine_sessions_empty_title, name),
                body = stringResource(R.string.machine_sessions_empty_body, name),
                action =
                    PanelAction(
                        stringResource(if (starting) R.string.new_session_creating else R.string.machine_sessions_new),
                        R.drawable.ic_add,
                        actions.onNewSession,
                    ),
                // the panel scrolls itself, which needs a bounded height inside this scroller
                modifier = Modifier.heightIn(max = window),
                busy = starting,
                enabled = !starting && !state.creating,
            )
            Spacer(Modifier.weight(1f))
        }
    }
}

// a search that finds nothing: what was looked for and the way back to the whole list, under what the banners say;
// laid out as the empty state is
@Composable
private fun NoMatch(
    state: MachineSessions,
    body: SessionsBody.NoMatch,
    actions: SessionActions,
    modifier: Modifier = Modifier,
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
            Banners(state, body.failure, actions.onRefresh, Modifier.widthIn(max = spacing.readableWidth))
            Spacer(Modifier.weight(1f))
            EmptyState(
                icon = R.drawable.ic_search,
                title = stringResource(R.string.search_no_match_title, body.query.trim()),
                body = stringResource(R.string.search_no_match_body),
                action = PanelAction(stringResource(R.string.search_clear), onClick = { actions.onSearch("") }),
                modifier = Modifier.heightIn(max = window),
            )
            Spacer(Modifier.weight(1f))
        }
    }
}

@Composable
private fun gutter() = if (currentNavLayout() == NavLayout.Bar) NgtermTheme.spacing.lg else NgtermTheme.spacing.xl

@Composable
private fun Listing(
    state: MachineSessions,
    body: SessionsBody.Sessions,
    actions: SessionActions,
    onAskEnd: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    val name = state.machine.title
    val wide = Modifier.widthIn(max = spacing.readableWidth)
    val attached = stringResource(R.string.machine_sessions_attached)
    val others = stringResource(R.string.machine_sessions_others, name)
    val topLevel = stringResource(R.string.machine_sessions_top_level)
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        horizontalAlignment = Alignment.CenterHorizontally,
        contentPadding = PaddingValues(horizontal = gutter(), vertical = spacing.sm),
        verticalArrangement = Arrangement.spacedBy(spacing.xs),
    ) {
        if (state.banners || body.failure != null) {
            item(key = "banners") {
                Banners(state, body.failure, actions.onRefresh, wide.padding(bottom = spacing.sm))
            }
        }
        val entry = @Composable { line: SessionLine, rowModifier: Modifier ->
            SessionEntry(line, name, actions, { onAskEnd(line.session.id) }, rowModifier)
        }
        group(attached, body.attached, wide, entry)
        group(topLevel, body.topLevel, wide, entry)
        group(others, body.others, wide, entry)
        item(key = "end") { Box(Modifier.heightIn(min = spacing.xxxl)) }
    }
}

private fun LazyListScope.group(
    title: String,
    lines: List<SessionLine>,
    modifier: Modifier,
    entry: @Composable (SessionLine, Modifier) -> Unit,
) {
    if (lines.isEmpty()) return
    item(key = "header:$title") {
        SectionHeader(title = title, count = lines.size, modifier = modifier.animateItem())
    }
    items(lines, key = { it.session.id }) { line ->
        entry(line, modifier.animateItem())
    }
}
