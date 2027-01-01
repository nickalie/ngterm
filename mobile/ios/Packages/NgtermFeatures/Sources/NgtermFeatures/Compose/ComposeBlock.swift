/// Why a draft can't go into the terminal now (mobile/android's `ComposeBlock`).
internal enum ComposeBlock: Equatable {
    /// The program doesn't read its input.
    case busy
    /// Its pane shows its chat in the terminal's place.
    case chat
    /// The pane it was written for is over: it closed, its program exited, or its session ended.
    case closed
    /// Another pane is selected than the one it was written for.
    case otherPane
    /// Its pane takes no typing: its link dropped, or another device has control.
    case paused

    /// What the sheet says.
    internal var words: String {
        switch self {
        case .busy:
            String(localized: "The program doesn't read its input now. Try again.")

        case .chat:
            String(localized: "This pane shows its chat. Show its terminal to insert your text.")

        case .closed:
            String(localized: "This pane has closed. Copy your text to keep it.")

        case .otherPane:
            String(localized: "Written for another pane. Go back to that pane to insert it.")

        case .paused:
            String(localized: "Typing is paused on this pane. Your text stays here.")
        }
    }
}
