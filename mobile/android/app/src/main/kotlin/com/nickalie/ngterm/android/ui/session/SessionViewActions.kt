package com.nickalie.ngterm.android.ui.session

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.chat.PaneView
import com.nickalie.ngterm.android.ui.page.ShownPages
import com.nickalie.ngterm.android.ui.terminal.TerminalKeyboard
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.PaneSize

/**
 * What the session view does: [onBack] (a phone's, back to the list; `null` where the list stays beside it),
 * [onFocus] gives a pane the focus, [onShow] shows a pane at its slot's grid ([onRetry] again, after it could not be),
 * [onTakeLead] is Take control, [onDetach], [onDuplicate], [onChatView] (Chat view) and [onEnd] are the menu's (End
 * confirmed first),
 * [onNextSession] and [onPreviousSession] are the keyboard's (`null` with no other session to go to: the chords are
 * then the program's), [onView] is the bar's Show chat and Show terminal, and
 * [onAlone] shows the session's selected pane alone (`true`) or the origin's split again (`false`), from a pane tab;
 * [onSessionLink] opens the session a session link tapped in a pane names; [onRetryNow] tries a waiting pane again at
 * once.
 */
data class SessionViewActions(
    val onBack: (() -> Unit)?,
    val onFocus: (SessionKey, String) -> Unit,
    val onShow: (PaneRef, PaneSize) -> Unit,
    val onRetry: (PaneRef, PaneSize) -> Unit,
    val onTakeLead: (PaneRef) -> Unit,
    val onDetach: (SessionKey) -> Unit,
    val onEnd: (SessionKey) -> Unit,
    val onNextSession: (() -> Unit)?,
    val onPreviousSession: (() -> Unit)?,
    val onView: (PaneRef, PaneView) -> Unit = { _, _ -> },
    val onAlone: (SessionKey, Boolean) -> Unit = { _, _ -> },
    val onChatView: (SessionKey, Boolean) -> Unit = { _, _ -> },
    val onDuplicate: (SessionKey) -> Unit = {},
    val onSessionLink: (SessionKey) -> Unit = {},
    val onRetryNow: (PaneRef) -> Unit = {},
)

@Composable
internal fun rememberPaneActions(
    keyboard: TerminalKeyboard,
    session: AttachedSession,
    actions: SessionViewActions,
    pages: ShownPages,
): PaneActions {
    val key = session.key
    val hidden = pages.state.over(key) != null
    return remember(keyboard, session.machine, session.name, actions, key, pages.actions, hidden) {
        PaneActions(
            keyboard = keyboard,
            machine = session.machine,
            session = session.name,
            onShow = actions.onShow,
            onRetry = actions.onRetry,
            // the Tab key still finds a hidden pane, which must not select it unseen
            onFocus = { if (!hidden) actions.onFocus(key, it) },
            onTakeLead = actions.onTakeLead,
            onDetach = { actions.onDetach(key) },
            onShowTerminal = { actions.onView(it, PaneView.Terminal) },
            onSessionLink = { actions.onSessionLink(SessionKey(key.machineId, it)) },
            onRetryNow = actions.onRetryNow,
            pages = pages.actions,
        )
    }
}
