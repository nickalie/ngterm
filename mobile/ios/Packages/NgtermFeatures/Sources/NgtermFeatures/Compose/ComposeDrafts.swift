import NgtermCore
import Observation

/// The text written for the terminals' panes and not sent yet (mobile/android's `ComposeDrafts`), each bound to the
/// pane it was written for, while the app runs: a lost link, another session or another window leaves it as it is.
@preconcurrency
@MainActor
@Observable
public final class ComposeDrafts {
    private var texts: [PaneRef: String] = [:]

    /// No drafts yet.
    public init() {
        // nothing is written yet
    }

    /// What is written for `pane`.
    public func text(for pane: PaneRef) -> String {
        texts[pane] ?? ""
    }

    /// Changes the draft of `pane`.
    public func write(_ text: String, for pane: PaneRef) {
        texts[pane] = text
    }

    /// Lets the draft of `pane` go, sent or given up.
    public func drop(_ pane: PaneRef) {
        texts[pane] = nil
    }

    deinit {
        // nothing to release
    }
}
