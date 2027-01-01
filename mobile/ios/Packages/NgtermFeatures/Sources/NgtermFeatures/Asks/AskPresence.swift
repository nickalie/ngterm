/// Whether an ask prompt's view shows, and so what its sheet may show: a reference, so a decision made later sees the
/// view's last word even once the view has gone.
///
/// A collapsed split view keeps the view of a session the user went back from, and it goes on hearing of every prompt.
@MainActor
internal final class AskPresence {
    /// Whether the view is on screen in its window.
    internal var isVisible = false
    /// Whether its window is in the background.
    internal var isInBackground = false

    /// Whether the user can see the view.
    internal var isShown: Bool {
        isVisible && !isInBackground
    }

    /// What the sheet shows now that it shows `shown` and the session's first prompt is `first`.
    ///
    /// No sheet stays over a view out of sight. One that is up as the app goes to the background stays for the user's
    /// return, but none opens there.
    internal func prompt(first: SessionPrompt?, shown: SessionPrompt?) -> SessionPrompt? {
        let isUp = shown != nil && first?.id == shown?.id
        return isVisible && (!isInBackground || isUp) ? first : nil
    }

    deinit {
        // nothing to release
    }
}
