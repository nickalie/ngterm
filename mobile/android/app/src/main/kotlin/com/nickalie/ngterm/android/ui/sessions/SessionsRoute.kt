package com.nickalie.ngterm.android.ui.sessions

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.data.SessionKey

/**
 * A machine's sessions, over its [SessionsViewModel]: the list, the New named session and Rename session dialogs and
 * the snackbar for what failed out of sight (a create, an End, an attach, a rename whose dialog was closed). It lists
 * the machine afresh when it opens (not again on a rotation), and goes [onBack] when the machine is removed meanwhile.
 * [onReviewHostKey] opens the changed-key stop; tapping a session attaches it and opens its view ([onOpenSession]), as
 * New session does with the one it creates.
 */
@Composable
fun SessionsRoute(
    graph: AppGraph,
    machineId: String,
    onBack: () -> Unit,
    onReviewHostKey: () -> Unit,
    onOpenSession: (SessionKey) -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SessionsViewModel = viewModel(key = "sessions:$machineId") { SessionsViewModel(graph, machineId) },
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val creating by viewModel.creating.collectAsStateWithLifecycle()
    val renaming by viewModel.renaming.collectAsStateWithLifecycle()
    val notice by viewModel.notice.collectAsStateWithLifecycle()
    val busy by viewModel.busy.collectAsStateWithLifecycle()
    val landing by viewModel.landing.collectAsStateWithLifecycle()
    var opened by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (!opened) {
            opened = true
            viewModel.opened()
        }
    }
    val back by rememberUpdatedState(onBack)
    val review by rememberUpdatedState(onReviewHostKey)
    val openSession by rememberUpdatedState(onOpenSession)
    OpenOnLanding(landing, viewModel::landed, onOpenSession)
    LaunchedEffect(state is SessionsUiState.Gone) {
        if (state is SessionsUiState.Gone) back()
    }
    val actions = rememberActions(viewModel, machineId, { back() }, { review() }) { openSession(it) }
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(notice) {
        val text = notice ?: return@LaunchedEffect
        snackbar.showSnackbar(text, withDismissAction = true, duration = SnackbarDuration.Long)
        viewModel.noticeShown()
    }
    Box(modifier = modifier.fillMaxSize()) {
        val ready = state as? SessionsUiState.Ready
        if (ready != null) {
            SessionsScreen(
                ready.sessions,
                actions,
                now = graph.connections.clock,
                starting = busy,
                query = viewModel.query,
            )
            creating?.let {
                NewSessionDialog(
                    machine = ready.sessions.machine.title,
                    state = it,
                    onCreate = viewModel::create,
                    onDismiss = viewModel::closeNewSession,
                )
            }
            renaming?.let {
                RenameSessionDialog(state = it, onRename = viewModel::rename, onDismiss = viewModel::closeRename)
            }
        }
        SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).safeDrawingPadding())
    }
}

@Composable
private fun rememberActions(
    viewModel: SessionsViewModel,
    machineId: String,
    onBack: () -> Unit,
    onReviewHostKey: () -> Unit,
    onOpenSession: (SessionKey) -> Unit,
): SessionActions {
    val uris = LocalUriHandler.current
    return remember(viewModel) {
        SessionActions(
            onBack = onBack,
            onNewSession = viewModel::newSession,
            onNewNamedSession = viewModel::openNamedSession,
            onRefresh = viewModel::refresh,
            onConnect = viewModel::connect,
            onReviewHostKey = onReviewHostKey,
            onOpenReadme = { uris.openUri(SERVER_SETUP_URL) },
            onOpen = { id -> viewModel.attach(id) { onOpenSession(SessionKey(machineId, id)) } },
            onDetach = viewModel::detach,
            onEnd = viewModel::end,
            onDuplicate = viewModel::duplicate,
            onRename = viewModel::openRename,
            onChatView = viewModel::setChatView,
            onSearch = viewModel::search,
            onCollapse = viewModel::collapse,
            onRecent = viewModel::showRecent,
            onQuestion = viewModel::openQuestion,
        )
    }
}

@Composable
private fun OpenOnLanding(
    landing: SessionKey?,
    onLand: () -> Unit,
    onOpenSession: (SessionKey) -> Unit,
) {
    val land by rememberUpdatedState(onLand)
    val open by rememberUpdatedState(onOpenSession)
    LaunchedEffect(landing) {
        val key = landing ?: return@LaunchedEffect
        land()
        open(key)
    }
}
