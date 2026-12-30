import NgtermDesign
import SwiftUI

/// An attached session under its machine in the sidebar (mobile/android's `SidebarSessions`): its name, its status and
/// its program's progress (the session's own view says its context), indented under the machine, the one this window
/// shows marked with a checkmark in the tint; a tap opens it.
///
/// A companion says "Companion of …" and sits one indent further under its parent when that is attached and shown
/// above it; one whose parent isn't keeps the line at the sessions' own indent, so it never reads as another's. One
/// with attached companions under it ends in their ``CompanionsToggle`` (`onCollapse`), and says how many while they
/// are collapsed.
internal struct SidebarSessionRow: View {
    internal let session: AttachedSession
    internal let isShown: Bool
    internal let onOpen: @MainActor () -> Void
    internal var onCollapse: @MainActor (Bool) -> Void = { _ in
        // a row with no companions has nothing to collapse
    }

    internal var body: some View {
        HStack(spacing: Spacing.small) {
            Button(action: onOpen) {
                label
            }
            .buttonStyle(.plain)
            .accessibilityAddTraits(isShown ? .isSelected : [])
            .accessibilityIdentifier("sidebar-session-\(session.key.sessionId)")
            if session.isCollapsible {
                CompanionsToggle(name: session.name, companions: session.companions, isCollapsed: session.isCollapsed) {
                    onCollapse(!session.isCollapsed)
                }
            }
        }
    }

    private var companionLine: String? {
        session.companionOf.map { parent in String(localized: "Companion of \(parent)") }
    }

    private var label: some View {
        HStack(spacing: Spacing.small) {
            SessionRow(
                name: session.name,
                line: companionLine,
                isCompanion: true,
                progress: session.live.progress?.work
            ) {
                if let status = session.status {
                    AgentStatusBadge(
                        status: status.text,
                        colorHex: status.color,
                        shape: status.shape,
                        blinks: status.blinks
                    )
                }
                if session.isCollapsed {
                    CompanionsCount(session.companions)
                }
            }
            .padding(.leading, session.isNested ? Spacing.xLarge : 0)
            .frame(maxWidth: .infinity, alignment: .leading)
            if isShown {
                Image(systemName: "checkmark")
                    .font(Typography.statusWord)
                    .foregroundStyle(Palette.tint.color)
                    .accessibilityHidden(true)
            }
        }
        .contentShape(Rectangle())
    }
}
