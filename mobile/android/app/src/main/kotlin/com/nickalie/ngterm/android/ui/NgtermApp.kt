package com.nickalie.ngterm.android.ui

import androidx.activity.compose.LocalActivity
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.AppSettings
import com.nickalie.ngterm.android.data.Diagnostics
import com.nickalie.ngterm.android.data.LogTag
import com.nickalie.ngterm.android.data.OpenTarget
import com.nickalie.ngterm.android.data.Pages
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.asks.AskPrompt
import com.nickalie.ngterm.android.ui.asks.NotificationPermissionPrompt
import com.nickalie.ngterm.android.ui.asks.PickPrompt
import com.nickalie.ngterm.android.ui.asks.QuestionPrompt
import com.nickalie.ngterm.android.ui.chat.ChatViewModel
import com.nickalie.ngterm.android.ui.chat.KeepDrafts
import com.nickalie.ngterm.android.ui.machines.HostKeySheet
import com.nickalie.ngterm.android.ui.machines.MachinesRoute
import com.nickalie.ngterm.android.ui.machines.MachinesUiState
import com.nickalie.ngterm.android.ui.machines.MachinesViewModel
import com.nickalie.ngterm.android.ui.machines.SignInSheet
import com.nickalie.ngterm.android.ui.machines.hostKeyQuestions
import com.nickalie.ngterm.android.ui.machines.signIns
import com.nickalie.ngterm.android.ui.onboarding.OnboardingActions
import com.nickalie.ngterm.android.ui.onboarding.OnboardingFlow
import com.nickalie.ngterm.android.ui.onboarding.OnboardingStep
import com.nickalie.ngterm.android.ui.onboarding.OnboardingViewModel
import com.nickalie.ngterm.android.ui.page.PageActions
import com.nickalie.ngterm.android.ui.page.PageColors
import com.nickalie.ngterm.android.ui.page.ShownPages
import com.nickalie.ngterm.android.ui.session.AttachedActions
import com.nickalie.ngterm.android.ui.session.AttachedUiState
import com.nickalie.ngterm.android.ui.session.KeepScreenOn
import com.nickalie.ngterm.android.ui.session.OpenSession
import com.nickalie.ngterm.android.ui.session.RailSessions
import com.nickalie.ngterm.android.ui.session.SessionViewModel
import com.nickalie.ngterm.android.ui.session.SessionsDestination
import com.nickalie.ngterm.android.ui.session.SidebarSessions
import com.nickalie.ngterm.android.ui.session.rememberAloneSessions
import com.nickalie.ngterm.android.ui.settings.SettingsRoute
import com.nickalie.ngterm.android.ui.terminal.ClipboardReadPrompt
import com.nickalie.ngterm.android.ui.terminal.TerminalState
import com.nickalie.ngterm.android.ui.terminal.rememberComposeDrafts
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.updates.UpdatePrompt
import com.nickalie.ngterm.core.ffi.PaneRef
import kotlinx.coroutines.flow.catch

private const val MACHINES = "machines"
private const val SESSIONS = "sessions"
private const val SETTINGS = "settings"

/**
 * The app's top-level destinations: the machines you reach, the sessions you have attached across them, and
 * settings.
 */
val AppDestinations =
    listOf(
        NavDestination(MACHINES, R.string.nav_machines, R.drawable.ic_machines),
        NavDestination(SESSIONS, R.string.nav_sessions, R.drawable.ic_sessions),
        NavDestination(SETTINGS, R.string.nav_settings, R.drawable.ic_settings),
    )

/** The Sessions destination's state, as [NgtermApp] collects it from its [SessionViewModel]. */
@Suppress("LongParameterList") // the destination's one state: a parameter per part it shows
private class SessionsUi(
    val state: AttachedUiState,
    val panes: Map<PaneRef, TerminalState>,
    val failures: Map<PaneRef, String>,
    val notice: String?,
    val chats: Map<PaneRef, ChatViewModel>,
    val query: String,
    val pages: ShownPages,
)

/** What the panes of [graph] need of the app on every destination: their chats' drafts kept, and the theme's look. */
@Composable
private fun KeepPanes(graph: AppGraph) {
    KeepDrafts(graph.chats)
    val palette = NgtermTheme.terminal
    val dark = NgtermTheme.dark
    LaunchedEffect(graph, palette, dark) { graph.panes.looks.themed(palette, dark) }
}

/**
 * The app over [graph]: the first run until it has a key, then [AdaptiveScaffold] over the top-level destinations,
 * with the host-key question, a program's clipboard read, the session on screen's ask,
 * a held question opened from a list, the notification permission and
 * the update sheet (an update notification's tap) as sheets over whichever is shown. Sessions holds the attached
 * sessions and the session view, and the rail and the sidebar list the attached sessions on every destination;
 * Settings sets them up and shows the loaded core's [coreVersion], and an open session keeps the screen on when
 * Settings asks for it. The selected destination survives a configuration change. A notification's tap
 * ([AppGraph.opens]) opens its session and pane through the session view model, or the app's first destination.
 */
@Composable
fun NgtermApp(
    graph: AppGraph,
    coreVersion: String,
    modifier: Modifier = Modifier,
    layout: NavLayout = currentNavLayout(),
    onboarding: OnboardingViewModel = viewModel { OnboardingViewModel(graph.keys) },
    machines: MachinesViewModel = viewModel { MachinesViewModel(graph) },
    sessions: SessionViewModel = viewModel { SessionViewModel(graph) },
) {
    val step by onboarding.step.collectAsStateWithLifecycle()
    KeepPanes(graph)
    when (step) {
        OnboardingStep.Loading -> {
            Box(modifier.fillMaxSize().background(MaterialTheme.colorScheme.background))
        }

        OnboardingStep.Done -> {
            var selected by rememberSaveable { mutableStateOf(MACHINES) }
            val select =
                remember(sessions) {
                    { to: String ->
                        if (to != selected) Diagnostics.info(LogTag.NAV, "destination=$to")
                        selected = to
                        if (to != SESSIONS) sessions.left()
                    }
                }
            val attached by sessions.state.collectAsStateWithLifecycle()
            val panes by sessions.panes.collectAsStateWithLifecycle()
            val failures by sessions.paneFailures.collectAsStateWithLifecycle()
            val notice by sessions.notice.collectAsStateWithLifecycle()
            val chats by sessions.chats.collectAsStateWithLifecycle()
            val actions = remember(sessions) { AttachedActions.of(sessions, onOpenMachines = { select(MACHINES) }) }
            val pages = shownPages(graph.pages, sessions)
            val target by graph.opens.pending.collectAsStateWithLifecycle()
            LaunchedEffect(target) {
                target?.let { opened ->
                    select(goTo(opened, sessions, graph.pages.holding.value))
                    graph.opens.consume(opened)
                }
            }
            OnScreen(graph, if (selected == SESSIONS) attached.open else null)
            Frame(
                graph = graph,
                coreVersion = coreVersion,
                layout = layout,
                selected = selected,
                onSelect = select,
                sessions = SessionsUi(attached, panes, failures, notice, chats, sessions.query, pages),
                actions = actions,
                modifier = modifier,
            )
            val state by machines.state.collectAsStateWithLifecycle()
            ConnectPrompts(state, onAnswerHostKey = machines::answerHostKey, onCancelSignIn = machines::disconnect)
            Prompts(graph) { key ->
                sessions.openLinked(key)
                select(SESSIONS)
            }
        }

        else -> {
            val actions = remember(onboarding) { OnboardingActions.of(onboarding) }
            OnboardingFlow(step, actions, modifier)
        }
    }
}

// the pages as the sessions' screens show them, on the app's colors
@Composable
private fun shownPages(
    pages: Pages,
    sessions: SessionViewModel,
): ShownPages {
    val state by pages.state.collectAsStateWithLifecycle()
    val actions = remember(pages, sessions) { PageActions.of(pages, onLeave = sessions::leavePage) }
    PageColors(pages)
    return ShownPages(state, actions)
}

// the sheets over whichever destination is shown; [onOpen] goes to the session of a question
@Composable
private fun Prompts(
    graph: AppGraph,
    onOpen: (SessionKey) -> Unit,
) {
    ClipboardReadPrompt(graph)
    AskPrompt(graph)
    QuestionPrompt(graph, onOpen)
    PickPrompt(graph)
    NotificationPermissionPrompt(graph)
    UpdatePrompt(graph.updates)
}

// the questions a connect waits on, one sheet at a time: a host key question first, then a machine's sign-in
@Composable
private fun ConnectPrompts(
    state: MachinesUiState,
    onAnswerHostKey: (id: String, fingerprint: String, trust: Boolean) -> Unit,
    onCancelSignIn: (id: String) -> Unit,
) {
    val hostKey = state.hostKeyQuestions().firstOrNull()
    if (hostKey != null) {
        val (machine, question) = hostKey
        key(machine.id, question.fingerprint) {
            HostKeySheet(
                machine = machine.title,
                address = machine.address,
                fingerprint = question.fingerprint,
                onAnswer = { trust -> onAnswerHostKey(machine.id, question.fingerprint, trust) },
            )
        }
        return
    }
    val (machine, signIn) = state.signIns().firstOrNull() ?: return
    key(machine.id) {
        SignInSheet(
            machine = machine.title,
            address = machine.address,
            message = signIn.message,
            url = signIn.url,
            onCancel = { onCancelSignIn(machine.id) },
        )
    }
}

// opens a notification's target: its session (and pane) under Sessions while it is attached ([attached]); Machines for
// a machine's, or for a session no longer attached (detached since, or gone with a process the system ended). A pane
// shown as its chat goes to its newest row, where the card the agent waits on is pinned; one in its terminal (the
// setting off, its terminal picked, or an origin with no chat) shows its terminal
private fun goTo(
    target: OpenTarget,
    sessions: SessionViewModel,
    attached: Map<String, Set<String>>,
): String {
    val session = target.sessionId?.takeIf { it in attached[target.machineId].orEmpty() } ?: return MACHINES
    val key = SessionKey(target.machineId, session)
    sessions.open(key)
    target.paneId?.let { pane ->
        sessions.focus(key, pane)
        sessions.reveal(PaneRef(key.machineId, key.sessionId, pane))
    }
    return SESSIONS
}

// tells the asks which session is on screen: the open one while Sessions shows it and the app is in the foreground. An
// activity recreated for a configuration change (a rotation, a theme switch) keeps it: the new one restores it on its
// first frame, and letting it go in between would post the sheet's ask as a notification.
@Composable
private fun OnScreen(
    graph: AppGraph,
    open: OpenSession?,
) {
    val activity = LocalActivity.current
    val changing = { activity?.isChangingConfigurations == true }
    // collected whatever the state: collecting only while started would never see the app leave
    val state by LocalLifecycleOwner.current.lifecycle.currentStateFlow
        .collectAsState()
    val shown = (open as? OpenSession.Live)?.key?.takeIf { state.isAtLeast(Lifecycle.State.STARTED) }
    LaunchedEffect(shown) { if (shown != null || !changing()) graph.asks.showing(shown) }
    DisposableEffect(graph) { onDispose { if (!changing()) graph.asks.showing(null) } }
}

@Composable
private fun Frame(
    graph: AppGraph,
    coreVersion: String,
    layout: NavLayout,
    selected: String,
    onSelect: (String) -> Unit,
    sessions: SessionsUi,
    actions: AttachedActions,
    modifier: Modifier = Modifier,
) {
    val open = sessions.state.open
    val settingsFlow = remember(graph) { graph.settings.settings.catch { emit(AppSettings()) } }
    val settings by settingsFlow.collectAsStateWithLifecycle(AppSettings())
    val shows = open is OpenSession.Live || open is OpenSession.Page
    if (selected == SESSIONS && shows && settings.keepScreenOn) KeepScreenOn()
    val then = { open: (SessionKey) -> Unit -> { key: SessionKey -> open(key).also { onSelect(SESSIONS) } } }
    val openSession = then(actions.onOpen)
    val groups = sessions.state.groups
    // the sessions showing a pane alone, kept through a trip to another destination
    val alone = rememberAloneSessions()
    val drafts = rememberComposeDrafts(graph.drafts)
    AdaptiveScaffold(
        destinations = AppDestinations,
        selected = selected,
        onSelect = onSelect,
        modifier = modifier,
        layout = layout,
        // a phone's open session has the whole screen
        navigationVisible = !(selected == SESSIONS && open != null),
        railContent =
            if (groups.isEmpty()) {
                null
            } else {
                { expanded -> RailSessions(groups, open?.key, expanded, openSession) }
            },
        sidebarContent = { SidebarSessions(groups, open?.key, openSession) },
    ) {
        val motion = NgtermTheme.motion
        AnimatedContent(
            targetState = selected,
            transitionSpec = { fadeIn(motion.standard()) togetherWith fadeOut(motion.quick()) },
            label = "destination",
        ) { destination ->
            when (destination) {
                MACHINES -> {
                    MachinesRoute(graph, onOpenSession = openSession, onReachSession = then(actions.onSessionLink))
                }

                SESSIONS -> {
                    SessionsDestination(
                        state = sessions.state,
                        panes = sessions.panes,
                        failures = sessions.failures,
                        compact = layout == NavLayout.Bar,
                        notice = sessions.notice,
                        actions = actions,
                        extraKeys = settings.extraKeys,
                        chats = sessions.chats,
                        alone = alone,
                        drafts = drafts,
                        query = sessions.query,
                        pages = sessions.pages,
                    )
                }

                else -> {
                    SettingsRoute(graph, coreVersion)
                }
            }
        }
    }
}
