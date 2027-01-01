import NgtermCore
import NgtermCoreFakes

/// Questions that a machine holds for the tests.
internal enum TestQuestions {
    /// The session `id`, named `name`, holding `ask` until `expiresMs` (never, by default) with `context` around it.
    internal static func session(
        _ id: String,
        name: String,
        ask: RemoteAsk,
        expiresMs: Int64?,
        context: String?
    ) -> RemoteSession {
        var session = fakeSession(id: id, name: name)
        session.status = "blocked"
        session.question = HeldQuestion(ask: ask, paneId: "P1", expiresMs: expiresMs, context: context)
        return session
    }

    /// ``session(_:name:ask:expiresMs:context:)`` for docs-site (`s1`) holding ``TestAsks/plain()``.
    internal static func plain(expiresMs: Int64?) -> RemoteSession {
        session("s1", name: "docs-site", ask: TestAsks.plain(), expiresMs: expiresMs, context: nil)
    }
}
