package com.nickalie.ngterm.android.ui.page

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

/** A strip for each page of [pages] over [session] that is hidden. */
@Composable
fun HiddenPages(
    pages: ShownPages,
    session: SessionKey,
    modifier: Modifier = Modifier,
) {
    Column(modifier) {
        pages.state.hidden(session).forEach { page ->
            val show = { pages.actions.onHide(page, false) }
            HiddenPageStrip(page.page.name, show, Modifier.padding(NgtermTheme.spacing.sm))
        }
    }
}

/** The page [name] that the user, or its machine, hid: Show ([onShow]) brings it back as it was. */
@Composable
fun HiddenPageStrip(
    name: String,
    onShow: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    val show = stringResource(R.string.page_show_named, name)
    Surface(
        modifier = modifier.fillMaxWidth(),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.small,
    ) {
        Row(
            modifier = Modifier.heightIn(min = spacing.touchTarget).padding(start = spacing.lg, end = spacing.xs),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = stringResource(R.string.page_hidden, name),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurface,
                modifier = Modifier.weight(1f).padding(vertical = spacing.sm),
            )
            TextButton(onClick = onShow, modifier = Modifier.semantics { contentDescription = show }) {
                Text(stringResource(R.string.page_show))
            }
        }
    }
}
