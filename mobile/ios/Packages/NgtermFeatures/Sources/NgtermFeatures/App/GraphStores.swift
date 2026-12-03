import Foundation
import NgtermPlatform

/// The small stores the app graph's parts keep their state in, beside the machines, the settings and the keys: the
/// attached set, the machines trusted with the clipboard, the notification choices, the status baseline and the
/// sessions' own chat views and the collapsed sessions.
@preconcurrency
@MainActor
public struct GraphStores {
    /// The sessions the app had attached, for a background refresh.
    public let attached: AttachedStore
    /// The machines whose programs read the clipboard unasked.
    public let clipboardTrust: ClipboardTrustStore
    /// The notification kinds turned off, and whether the app asked to notify.
    public let notificationPrefs: NotificationPrefsStore
    /// The last agent status seen of each attached session.
    public let statusBaseline: StatusBaselineStore
    /// The sessions whose More menu set their own Agent chat view.
    public let sessionChatViews: SessionChatViewsStore
    /// The sessions the user collapsed on the session lists.
    public let collapsedSessions: CollapsedSessionsStore

    /// Every store kept in `directory`: the app's Application Support unless a test gives its own.
    public init(directory: URL = .applicationSupportDirectory) {
        attached = AttachedStore(directory: directory)
        clipboardTrust = ClipboardTrustStore(directory: directory)
        notificationPrefs = NotificationPrefsStore(directory: directory)
        statusBaseline = StatusBaselineStore(directory: directory)
        sessionChatViews = SessionChatViewsStore(directory: directory)
        collapsedSessions = CollapsedSessionsStore(directory: directory)
    }
}
