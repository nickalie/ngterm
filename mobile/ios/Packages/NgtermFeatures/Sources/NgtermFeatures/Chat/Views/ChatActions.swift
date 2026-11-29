/// What a chat does, besides its model's own calls: show the pane's terminal, send, attach a picked file, and take the
/// keyboard handed over as its prompt field comes on.
internal struct ChatActions {
    internal let onShowTerminal: @MainActor () -> Void
    internal let onSend: @MainActor () -> Void
    internal let onAttach: @MainActor (PickedFile) -> Void
    internal let onCancelUpload: @MainActor () -> Void
    internal let onUploadShown: @MainActor () -> Void
    /// Takes the keyboard handed over to the chat, once, for the prompt field now in a window.
    ///
    /// True means that the field takes the focus. A call uses up the hand-over, so call it only to take it.
    internal let takesHandover: @MainActor () -> Bool
}
