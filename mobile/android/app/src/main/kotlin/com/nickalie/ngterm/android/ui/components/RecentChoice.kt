package com.nickalie.ngterm.android.ui.components

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.RecentSpan

/** The words of a span. */
@get:StringRes
val RecentSpan.label: Int
    get() =
        when (this) {
            RecentSpan.All -> R.string.recent_all
            RecentSpan.Minutes5 -> R.string.recent_5
            RecentSpan.Minutes15 -> R.string.recent_15
            RecentSpan.Hour -> R.string.recent_60
        }

/** How far back a list goes: a chip with the choice, on while it hides anything, and its menu of the four spans. */
@Composable
fun RecentChoice(
    recent: RecentSpan,
    onRecent: (RecentSpan) -> Unit,
    modifier: Modifier = Modifier,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    Box(modifier) {
        FilterChip(
            selected = recent != RecentSpan.All,
            onClick = { open = true },
            label = { Text(stringResource(recent.label)) },
            trailingIcon = {
                Icon(painterResource(R.drawable.ic_chevron), contentDescription = null, Modifier.size(18.dp))
            },
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            RecentSpan.entries.forEach { span ->
                DropdownMenuItem(
                    text = { Text(stringResource(span.label)) },
                    leadingIcon = { RadioButton(selected = span == recent, onClick = null) },
                    onClick = {
                        open = false
                        onRecent(span)
                    },
                    modifier = Modifier.semantics { selected = span == recent },
                )
            }
        }
    }
}
