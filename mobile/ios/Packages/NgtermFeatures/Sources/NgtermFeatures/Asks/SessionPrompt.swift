/// What the sheet over a session shows: its first open ask, or once none is open, its first open pick, and with
/// neither the draft open in its compose sheet.
internal enum SessionPrompt: Hashable, Identifiable {
    /// An ask (``AskQuestion``).
    case ask(OpenAsk)
    /// The draft being written for a pane (``ComposeSheet``).
    case compose(Composer)
    /// A pick (``PickQuestion``).
    case pick(OpenPick)

    /// Its name among every prompt.
    internal var id: String {
        switch self {
        case .ask(let open):
            "ask:\(open.id)"

        case .compose(let composer):
            "compose:\(ObjectIdentifier(composer))"

        case .pick(let open):
            "pick:\(open.id)"
        }
    }
}
