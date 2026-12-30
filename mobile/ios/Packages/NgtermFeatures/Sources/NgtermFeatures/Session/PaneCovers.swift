import NgtermDesign

/// The veils over a pane that can't be used as it is (mobile/android's `LeadCover`).
///
/// Each has the action that fixes it: **Take control** for a follower, Detach for a program that exited, Retry for a
/// pane that could not be shown; a tap anywhere on it does its ``PaneCover/tap``. The panels (reconnecting, ended) are
/// no veils: they are the ``PaneNoticePanel``.
internal enum PaneCovers {
    /// How much of the app's own ground goes under a veil over a ground that is apart (``TerminalLook/isApart``): the
    /// veil's material alone would let a light terminal through to the light text of a dark app.
    internal static let apartGround = 0.85

    /// The veil for `cover` over a pane on `machine`; `nil` for the panels, which veil nothing. `onRetryNow` tries a
    /// waiting pane again at once.
    @MainActor
    internal static func veil(
        _ cover: PaneCover,
        machine: String,
        onTakeLead: @escaping @MainActor () -> Void,
        onDetach: @escaping @MainActor () -> Void,
        onRetry: @escaping @MainActor () -> Void,
        onRetryNow: @escaping @MainActor () -> Void
    ) -> Cover? {
        let onTap = cover.tap.map { kind in
            switch kind {
            case .takeLead:
                RowAction(String(localized: "Take control"), perform: onTakeLead)

            case .retryNow:
                RowAction(String(localized: "Retry now"), perform: onRetryNow)
            }
        }
        return switch cover {
        case .follower:
            Cover(
                systemImage: "hand.raised",
                title: String(localized: "Another device is driving this pane"),
                message: String(
                    localized: """
                        Its size and keys are the other device's. Take control to type here; the other device \
                        follows.
                        """
                ),
                action: onTap,
                onTap: onTap
            )

        case .attaching:
            Cover(
                systemImage: nil,
                title: String(localized: "Attaching"),
                message: String(localized: "Reading this pane from \(machine)."),
                onTap: onTap
            )

        case .taking:
            Cover(
                systemImage: nil,
                title: String(localized: "Taking control"),
                message: String(localized: "Reading this pane from \(machine)."),
                onTap: onTap
            )

        case .ended, .reconnecting:
            nil

        case .exited(let code, let signal):
            Cover(
                systemImage: "stop.circle",
                title: String(localized: "The program exited"),
                message: exited(code: code, signal: signal),
                action: RowAction(String(localized: "Detach"), perform: onDetach),
                onTap: onTap
            )

        case .failed(let reason):
            Cover(
                systemImage: "exclamationmark.triangle",
                title: String(localized: "Can't show this pane"),
                message: reason,
                action: RowAction(String(localized: "Retry"), perform: onRetry),
                onTap: onTap
            )
        }
    }

    private static func exited(code: UInt32?, signal: String?) -> String {
        if let signal {
            return String(localized: "Stopped by \(signal). The last screen stays as it was.")
        }
        if let code {
            return String(localized: "Exit code \(Int(code)). The last screen stays as it was.")
        }
        return String(localized: "The last screen stays as it was.")
    }
}
