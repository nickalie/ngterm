/// Whether a session's panes running an agent show as a chat, and how to set it for that session alone.
public struct ChatViewChoice {
    /// Whether they show as a chat: never while Settings' Agent chat view is off, else the session's own choice; never
    /// in a session whose app has none.
    public let isOn: Bool
    /// Whether the session's menus show Chat view: Settings' Agent chat view is on.
    public let isOffered: Bool
    /// The name of the app without a chat view that the session is one of ("agterm"), or `nil` when its app has one.
    public let noChatOn: String?
    /// Sets the session's own choice; one equal to Settings' follows Settings again.
    public let set: @MainActor (Bool) -> Void

    /// The choice `isOn`, set through `set`, in a session whose app has no chat view when `noChatOn` names it, its
    /// menus showing it when `isOffered`.
    @preconcurrency
    public init(
        isOn: Bool,
        noChatOn: String? = nil,
        isOffered: Bool = true,
        set: @escaping @MainActor (Bool) -> Void
    ) {
        self.isOn = isOn && noChatOn == nil
        self.isOffered = isOffered
        self.noChatOn = noChatOn
        self.set = set
    }
}
