/// What a chat does, besides its model's own calls: show the pane's terminal, send, attach a picked file, and take the
/// keyboard handed over as its prompt field comes on.
internal struct ChatActions {
    internal let onShowTerminal: @MainActor () -> Void
    internal let onSend: @MainActor () -> Void
    internal let onAttach: @MainActor (PickedFile) -> Void
    internal let onCancelUpload: @MainActor () -> Void
    internal let onUploadShown: @MainActor () -> Void
    /// Whether the prompt field, now in a window, takes the keyboard handed over to the chat.
    internal let takesHandover: @MainActor () -> Bool
}
