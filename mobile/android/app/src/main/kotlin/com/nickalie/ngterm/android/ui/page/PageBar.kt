package com.nickalie.ngterm.android.ui.page

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.OpenPage
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.RemotePage

/**
 * The bar over a page: Close, the page's name and title, and what the page offers. Back and forward show on a page
 * with navigation, the search on a text file or a log, and Hide on a page over a session or a pane. At a large text
 * size the name has a line of its own over the buttons.
 */
@Composable
fun PageBar(
    open: OpenPage,
    actions: PageActions,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Column(modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainer).testTag("page-bar")) {
        if (LocalDensity.current.fontScale >= LARGE_TEXT) {
            Name(open.page, LARGE_LINES, Modifier.padding(horizontal = spacing.lg).padding(top = spacing.sm))
            Row(Modifier.fillMaxWidth().padding(horizontal = spacing.xs)) {
                Close(open, actions)
                Spacer(Modifier.weight(1f))
                Buttons(open, actions)
            }
        } else {
            Row(
                Modifier.fillMaxWidth().heightIn(min = spacing.touchTarget).padding(horizontal = spacing.xs),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Close(open, actions)
                Name(open.page, 1, Modifier.weight(1f).padding(end = spacing.sm))
                Buttons(open, actions)
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    }
}

@Composable
private fun Name(
    page: RemotePage,
    lines: Int,
    modifier: Modifier = Modifier,
) {
    Column(modifier.semantics(mergeDescendants = true) { heading() }) {
        Text(
            text = page.name,
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.onSurface,
            maxLines = lines,
            overflow = TextOverflow.Ellipsis,
        )
        // the page's own title, unless it only repeats the name
        page.title?.takeIf { it != page.name && it.isNotBlank() }?.let { title ->
            Text(
                text = title,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = lines,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun Close(
    open: OpenPage,
    actions: PageActions,
) = BarButton(R.string.page_close, R.drawable.ic_close) { actions.onClose(open) }

@Composable
private fun RowScope.Buttons(
    open: OpenPage,
    actions: PageActions,
) {
    val page = open.page
    if (page.navigation) {
        BarButton(R.string.page_back, R.drawable.ic_back, page.canGoBack) { actions.onNavigate(open, false) }
        BarButton(R.string.page_forward, R.drawable.ic_forward, page.canGoForward) { actions.onNavigate(open, true) }
    }
    if (page.searchable) BarButton(R.string.page_search, R.drawable.ic_search) { actions.onSearch(open) }
    BarButton(R.string.page_reload, R.drawable.ic_retry) { actions.onReload(open) }
    if (!page.isSession) BarButton(R.string.page_hide, R.drawable.ic_hide) { actions.onHide(open, true) }
}

@Composable
private fun BarButton(
    label: Int,
    @DrawableRes icon: Int,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    IconButton(onClick = onClick, enabled = enabled) {
        Icon(painterResource(icon), contentDescription = stringResource(label))
    }
}

// where the name and the buttons no longer fit on one line of a phone
private const val LARGE_TEXT = 1.5f
private const val LARGE_LINES = 2
