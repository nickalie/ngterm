import NgtermCore
import Observation

/// The draft of ``pane`` in the compose sheet, on its way from its ``ComposeDrafts`` into the terminal
/// (mobile/android's `ComposeInsert`).
@MainActor
@Observable
internal final class Composer: Hashable {
    /// The pane it is written for.
    internal let pane: PaneRef
    /// Why the last insert failed, until the next edit.
    internal private(set) var refusal: ComposeBlock?
    /// Whether the text could run a command and waits for the user's yes.
    internal private(set) var isConfirming = false
    @ObservationIgnored private let drafts: ComposeDrafts

    /// What is written.
    internal var text: String {
        drafts.text(for: pane)
    }

    internal init(pane: PaneRef, drafts: ComposeDrafts) {
        self.pane = pane
        self.drafts = drafts
    }

    nonisolated internal static func == (one: Composer, other: Composer) -> Bool {
        one === other
    }

    nonisolated internal func hash(into hasher: inout Hasher) {
        hasher.combine(ObjectIdentifier(self))
    }

    /// An edit of the text.
    internal func write(_ text: String) {
        refusal = nil
        drafts.write(text, for: pane)
    }

    /// The user's no to text that could run a command: it stays a draft.
    internal func refuse() {
        isConfirming = false
    }

    /// The user's Cancel: the text is given up.
    internal func drop() {
        drafts.drop(pane)
    }

    /// Pastes the draft into `terminal` (`nil`: its pane takes no typing) and lets it go; whether it went.
    ///
    /// Text that could run a command waits for the user's yes unless `allowUnsafe`.
    internal func insert(into terminal: (any PaneClient)?, allowUnsafe: Bool) -> Bool {
        isConfirming = false
        refusal = nil
        guard let terminal else {
            refusal = .paused
            return false
        }
        do {
            guard try terminal.paste(text: text, allowUnsafe: allowUnsafe) != .unsafe else {
                isConfirming = true
                return false
            }
        } catch PaneInputError.Backpressure {
            refusal = .busy
            return false
        } catch {
            refusal = .paused
            return false
        }
        drop()
        return true
    }

    deinit {
        // nothing to release: the drafts keep the text
    }
}
