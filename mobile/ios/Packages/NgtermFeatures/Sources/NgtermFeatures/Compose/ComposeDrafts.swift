import NgtermCore
import Observation

/// The text written for the terminals' panes and not sent yet (mobile/android's `ComposeDrafts`), each bound to the
/// pane it was written for, while the app runs: a lost link, another session or another window leaves it as it is.
@preconcurrency
@MainActor
@Observable
public final class ComposeDrafts {
    /// The most a draft holds, in UTF-16 units: as an ask's text field.
    public static let maxLength = 65_536

    private var texts: [PaneRef: String] = [:]

    /// No drafts yet.
    public init() {
        // nothing is written yet
    }

    /// What is written for `pane`.
    public func text(for pane: PaneRef) -> String {
        texts[pane] ?? ""
    }

    /// Changes the draft of `pane`; a text past ``maxLength`` is refused whole.
    public func write(_ text: String, for pane: PaneRef) {
        if text.utf16.count <= Self.maxLength {
            texts[pane] = text
        }
    }

    /// Lets the draft of `pane` go, sent or given up.
    public func drop(_ pane: PaneRef) {
        texts[pane] = nil
    }

    deinit {
        // nothing to release
    }
}
