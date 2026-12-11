import NgtermDesign
import SwiftUI

/// What lies over a pane whose attach ended without its program's exit (mobile/android's `PaneNotice`, upstream's
/// `RemotePaneNotice`): its link went and it waits to reconnect, or its session ended on its machine.
///
/// The last screen stays under a light scrim that takes every touch, with a panel along the pane's bottom. While it
/// reconnects, the panel says why the link went, and a tap on the panel or the scrim tries again now (`onRetry`); an
/// ended session's panel has Close (`onClose`). VoiceOver hears the panel as it comes, and still reads the screen.
internal struct PaneNoticePanel: View {
    /// What the panel says.
    internal enum Kind: Equatable {
        /// The link to `host` went, for `reason` (the transport's words, when known).
        case reconnecting(host: String, reason: String?)
        /// The session `name` ended on `host`.
        case ended(name: String, host: String)
    }

    // light enough that the last screen reads through it, heavy enough to say it isn't live
    private static let scrim = 0.4

    internal let kind: Kind
    internal let onRetry: @MainActor () -> Void
    internal let onClose: @MainActor () -> Void

    internal var body: some View {
        ZStack(alignment: .bottom) {
            Rectangle()
                .fill(Color(uiColor: .systemBackground).opacity(Self.scrim))
                .contentShape(Rectangle())
                .onTapGesture {
                    // the scrim takes the touch, as the pane under it isn't live; a reconnecting pane tries again
                    if case .reconnecting = kind {
                        onRetry()
                    }
                }
                .accessibilityHidden(true)
            panel
                .padding(Spacing.small)
        }
    }

    @ViewBuilder private var panel: some View {
        switch kind {
        case .reconnecting(let host, let reason):
            card(systemImage: "wifi.exclamationmark", title: String(localized: "Connection to \(host) lost")) {
                Text(String(localized: "Reconnecting… · tap to retry now"))
                    .font(Typography.note)
                    .foregroundStyle(Palette.secondaryText.color)
                if let reason {
                    Text(verbatim: "ssh: \(reason)")
                        .font(Typography.address)
                        .foregroundStyle(Palette.secondaryText.color)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: Radius.medium, style: .continuous))
            .onTapGesture(perform: onRetry)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isButton)
            .accessibilityHint(String(localized: "Retries now"))
            .accessibilityAction {
                onRetry()
            }
            .accessibilityIdentifier("remote-pane-notice")

        case .ended(let name, let host):
            card(systemImage: "xmark.circle", title: String(localized: "\(name) on \(host) ended")) {
                Button(String(localized: "Close"), action: onClose)
                    .buttonStyle(.borderless)
                    .font(Typography.banner)
            }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("remote-pane-notice")
        }
    }

    private var title: String {
        switch kind {
        case .reconnecting(let host, _):
            String(localized: "Connection to \(host) lost")

        case .ended(let name, let host):
            String(localized: "\(name) on \(host) ended")
        }
    }

    private func card(
        systemImage: String,
        title: String,
        @ViewBuilder lines: () -> some View
    ) -> some View {
        HStack(alignment: .top, spacing: Spacing.medium) {
            Image(systemName: systemImage)
                .font(.title3)
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: Spacing.xxSmall) {
                Text(title)
                    .font(Typography.banner)
                lines()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, Spacing.large)
        .padding(.vertical, Spacing.medium)
        .background(
            Color(uiColor: .secondarySystemBackground),
            in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
        )
        .onAppear {
            AccessibilityNotification.Announcement(self.title).post()
        }
    }
}
