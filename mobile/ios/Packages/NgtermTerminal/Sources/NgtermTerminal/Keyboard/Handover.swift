/// The focus one terminal hands the next as the session view moves the selection (``TerminalKeyboard/handOver()``).
internal enum Handover {
    /// The focus of a chat's prompt field while a hardware keyboard is attached: taken from the field, which holds the
    /// first responder until then, with the soft keyboard closed.
    case fieldFocus
    /// The focus, the soft keyboard closed.
    case focus
    /// The focus with the soft keyboard open.
    case withKeyboard
}
