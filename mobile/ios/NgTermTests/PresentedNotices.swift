import NgtermPlatform
import UserNotifications

/// Stands in as the notification center's delegate, to see the notifications the system presents to the app in the
/// foreground as they reach the user; ``restore()`` puts the hosted app's own delegate back.
///
/// It is also the delivered list of the notices it saw presented, for ``SystemNotices/init(delivered:)``: the system's
/// own list does not get a hosted test app's notices on a simulator.
@MainActor
internal final class PresentedNotices: NSObject, UNUserNotificationCenterDelegate, DeliveredNotices {
    /// A presented notification, as the user sees it.
    internal struct Shown: Equatable, Sendable {
        /// Its title.
        internal var title: String
        /// The line under its title.
        internal var subtitle: String
        /// Its text.
        internal var body: String
        /// The thread it groups under.
        internal var threadId: String
        /// The category of its buttons; empty for none.
        internal var category: String
        /// What its tap carries back, as the app reads it.
        internal var info: [String: String]
    }

    /// The system did not present the notice before the wait's deadline.
    internal struct TimedOut: Error {}

    // one wait fits the suites' 1 min limit: 10 s ran out on an iPad just after its boot (nightly run 46430528205)
    private static let limitSeconds = 40
    private static let presentationLimit = Duration.seconds(limitSeconds)

    private let previous: (any UNUserNotificationCenterDelegate)?
    private var shown: [String: Shown] = [:]
    private var listed: [UNNotificationRequest] = []
    private var waiting: [String: AsyncStream<Shown>.Continuation] = [:]

    /// Stands in from now on.
    override internal init() {
        previous = UNUserNotificationCenter.current().delegate
        super.init()
        UNUserNotificationCenter.current().delegate = self
    }

    /// Puts the app's own delegate back.
    internal func restore() {
        UNUserNotificationCenter.current().delegate = previous
    }

    /// The requests of the notifications presented and not removed, the last presentation of an id only.
    internal func requests() -> [UNNotificationRequest] {
        listed
    }

    /// Takes the notifications `ids` out of the presented list.
    internal func remove(_ ids: [String]) {
        listed.removeAll { ids.contains($0.identifier) }
    }

    /// The notification `id` once the system presents it, bounded by the presentation limit.
    internal func presented(_ id: String) async throws -> Shown {
        try await presented(id, timeout: Self.presentationLimit)
    }

    /// The notification `id` once the system presents it, or an error on cancellation or after `timeout`; one presented
    /// before the wait returns at once.
    internal func presented(_ id: String, timeout: Duration) async throws -> Shown {
        try Task.checkCancellation()
        if let seen = shown[id] {
            return seen
        }
        let (presentations, continuation) = AsyncStream<Shown>.makeStream()
        waiting[id] = continuation
        let deadline = Task {
            try? await Task.sleep(for: timeout)
            continuation.finish()
        }
        defer {
            deadline.cancel()
            waiting[id] = nil
        }
        var iterator = presentations.makeAsyncIterator()
        let seen = await iterator.next()
        try Task.checkCancellation()
        guard let seen else {
            throw TimedOut()
        }
        return seen
    }

    nonisolated internal func userNotificationCenter(
        _: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        let content = notification.request.content
        let seen = Shown(
            title: content.title,
            subtitle: content.subtitle,
            body: content.body,
            threadId: content.threadIdentifier,
            category: content.categoryIdentifier,
            info: SystemNotices.info(of: notification)
        )
        var userInfo: [String: String] = [:]
        for case (let key as String, let value as String) in content.userInfo {
            userInfo[key] = value
        }
        await arrived(notification.request.identifier, userInfo: userInfo, seen)
        return []
    }

    private func arrived(_ id: String, userInfo: [String: String], _ seen: Shown) {
        let content = UNMutableNotificationContent()
        content.userInfo = userInfo
        listed.removeAll { $0.identifier == id }
        listed.append(UNNotificationRequest(identifier: id, content: content, trigger: nil))
        guard let waiter = waiting.removeValue(forKey: id) else {
            shown[id] = seen
            return
        }
        waiter.yield(seen)
        waiter.finish()
    }

    deinit {
        // nothing to release: restore() hands the center back
    }
}
