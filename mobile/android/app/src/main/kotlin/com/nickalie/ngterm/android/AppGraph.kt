package com.nickalie.ngterm.android

import com.nickalie.ngterm.android.data.AppKeys
import com.nickalie.ngterm.android.data.Asks
import com.nickalie.ngterm.android.data.ClipboardReads
import com.nickalie.ngterm.android.data.Connections
import com.nickalie.ngterm.android.data.Creates
import com.nickalie.ngterm.android.data.MachineStore
import com.nickalie.ngterm.android.data.NotificationPrefs
import com.nickalie.ngterm.android.data.OpenRequests
import com.nickalie.ngterm.android.data.Pages
import com.nickalie.ngterm.android.data.PhoneName
import com.nickalie.ngterm.android.data.Picks
import com.nickalie.ngterm.android.data.Questions
import com.nickalie.ngterm.android.data.SessionList
import com.nickalie.ngterm.android.data.SettingsStore
import com.nickalie.ngterm.android.platform.PinnedHostKeys
import com.nickalie.ngterm.android.ui.chat.PaneChats
import com.nickalie.ngterm.android.ui.session.SessionPanes
import com.nickalie.ngterm.android.ui.terminal.ComposeDrafts
import com.nickalie.ngterm.android.update.AppUpdates
import com.nickalie.ngterm.core.ffi.AppLogInterface
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.agtermCodeNote
import com.nickalie.ngterm.core.ffi.readPairingCode
import kotlinx.coroutines.flow.StateFlow

/**
 * What the app's screens work with, made once per process: the machines, the keys, the pinned host keys, the
 * connections over the mobile core, the attached sessions' live state and their shown panes, the pages that the
 * machines opened, the panes' chat view and their chats, the programs' clipboard reads, the origins' open asks, the
 * held question on screen and the picks, the notification choices, the app's settings, where a notification's tap
 * asked the app to go, whether the device is online, the app's own updates (the GitHub build's; none in Google
 * Play's), the session create under way, the diagnostic log Settings shows, and what the session lists show (their
 * search and the collapsed sessions), the core's reader of a pairing code and its note about one of agterm, the name
 * this device pairs under until the user gives another, and the text written for the terminals and not sent yet.
 * [NgtermApplication] makes the real one; the tests make one over fakes.
 */
@Suppress("LongParameterList") // the process's one graph: a parameter per part the screens share
class AppGraph(
    val machines: MachineStore,
    val keys: AppKeys,
    val pins: PinnedHostKeys,
    val connections: Connections,
    val clipboardReads: ClipboardReads,
    val panes: SessionPanes,
    val pages: Pages,
    val chats: PaneChats,
    val asks: Asks,
    val questions: Questions,
    val picks: Picks,
    val notificationPrefs: NotificationPrefs,
    val settings: SettingsStore,
    val opens: OpenRequests,
    val online: StateFlow<Boolean>,
    val logs: AppLogInterface,
    val sessionList: SessionList,
    val updates: AppUpdates? = null,
    val creates: Creates = Creates(),
    val readCode: (String) -> PairingOffer? = { readPairingCode(it) },
    val codeNote: (String) -> String? = { agtermCodeNote(it) },
    val phoneName: String = PhoneName.FALLBACK,
    val drafts: ComposeDrafts = ComposeDrafts(),
)

/** The application, as what holds the process's [AppGraph]: the app's own, or a test's. */
interface GraphOwner {
    val graph: AppGraph
}
