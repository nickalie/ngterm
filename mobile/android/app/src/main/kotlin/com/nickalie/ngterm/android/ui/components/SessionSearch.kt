package com.nickalie.ngterm.android.ui.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.material3.DockedSearchBar
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SearchBarDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.LayoutDirection
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

/**
 * The session lists' search: Material's docked search bar, never expanded, as the list under it is the results. The
 * magnifier leads, "Search sessions" holds its place, and Clear search ends it once there is text. The keyboard's
 * search key only closes the keyboard, as the list follows each letter.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SessionSearchField(
    query: String,
    onQuery: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val focus = LocalFocusManager.current
    DockedSearchBar(
        inputField = {
            SearchBarDefaults.InputField(
                query = query,
                onQueryChange = onQuery,
                onSearch = { focus.clearFocus() },
                expanded = false,
                onExpandedChange = {},
                placeholder = { Text(stringResource(R.string.search_sessions)) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_search), contentDescription = null) },
                trailingIcon =
                    if (query.isEmpty()) {
                        null
                    } else {
                        {
                            IconButton(onClick = { onQuery("") }) {
                                Icon(
                                    painterResource(R.drawable.ic_close),
                                    contentDescription = stringResource(R.string.search_clear),
                                )
                            }
                        }
                    },
            )
        },
        expanded = false,
        onExpandedChange = {},
        modifier = modifier,
    ) {}
}

/**
 * A session row's control over its companions: a chevron pointing down while they show and along the line while they
 * are [collapsed] (turning between the two), read by TalkBack as what a tap does and the state it leaves.
 */
@Composable
fun CompanionsToggle(
    name: String,
    companions: Int,
    collapsed: Boolean,
    onCollapse: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val along = if (LocalLayoutDirection.current == LayoutDirection.Rtl) QUARTER_TURN else -QUARTER_TURN
    val turn by animateFloatAsState(
        targetValue = if (collapsed) along else 0f,
        animationSpec = NgtermTheme.motion.quick(),
        label = "companions",
    )
    val action =
        if (collapsed) {
            pluralStringResource(R.plurals.session_companions_show, companions, companions, name)
        } else {
            stringResource(R.string.session_companions_hide, name)
        }
    val state =
        stringResource(if (collapsed) R.string.session_companions_hidden else R.string.session_companions_shown)
    IconButton(
        onClick = { onCollapse(!collapsed) },
        modifier =
            modifier.semantics {
                contentDescription = action
                stateDescription = state
            },
    ) {
        Icon(
            painterResource(R.drawable.ic_chevron),
            contentDescription = null,
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.rotate(turn),
        )
    }
}

private const val QUARTER_TURN = 90f
