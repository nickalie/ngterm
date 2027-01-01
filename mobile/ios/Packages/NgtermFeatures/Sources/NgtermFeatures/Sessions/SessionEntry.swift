import NgtermDesign
import SwiftUI

/// One session's row: its name, its context (or its working directory) or the parent it is a companion of, and its
/// agent's status; "Ending" or "Duplicating" with a spinner while its End or its Duplicate is under way.
///
/// A tap attaches it and opens it (the list's selection), or opens the question it holds for the user (`onQuestion`),
/// whose title it shows; Attach in the menu opens the session then. Its context menu has Attach or Detach, Duplicate
/// session (`onDuplicate`: the copy opens in control; no tap while a create is under way), Chat view (checked while its
/// panes running an agent show as a chat), Rename session (`onRename`: the screen's sheet) and End session; its swipe
/// actions, End session and, when attached, Detach, which VoiceOver offers as the row's actions. End session only asks
/// (`onAskEnd`): the screen confirms it.
///
/// A page session's row opens its page: Attach or Detach, Rename session and End session. A row that opens nothing here
/// (a session that ended) is inert: no Attach, Duplicate or Chat view, only
/// Rename session and End session (which closes its record there). A session that ended while its server scratch runs
/// opens on that scratch: Attach or Detach, Rename session and End session.
///
/// A row with companions under it ends in their ``CompanionsToggle`` (`onCollapse`), unless a search match among them
/// holds them open; while they are collapsed, the row says how many under its status.
internal struct SessionEntry: View {
    internal let line: SessionLine
    internal let chatView: ChatViewChoice
    internal let onOpen: @MainActor () -> Void
    internal var onQuestion: @MainActor () -> Void = {
        // a row with no question has none to open
    }
    internal let onDetach: @MainActor () -> Void
    internal let onDuplicate: @MainActor () -> Void
    internal let onRename: @MainActor () -> Void
    internal let onAskEnd: @MainActor () -> Void
    internal var onCollapse: @MainActor (Bool) -> Void = { _ in
        // a row with no companions has nothing to collapse
    }

    internal var body: some View {
        HStack(spacing: Spacing.small) {
            if line.question == nil {
                row
            } else {
                // a button of its own: a list's selection would hold the row, and take no second tap on it
                Button(action: onQuestion) {
                    row.contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            if line.isCollapsible {
                CompanionsToggle(name: line.session.name, companions: line.companions, isCollapsed: line.isCollapsed) {
                    onCollapse(!line.isCollapsed)
                }
            }
        }
        .contextMenu {
            ForEach(line.menu, id: \.self) { item in
                menuButton(item)
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            // no destructive role: the row stays until the machine's listing lets it go, after the confirmation
            Button(String(localized: "End session"), systemImage: "xmark.circle", action: onAskEnd)
                .tint(Palette.failed.color)
                .disabled(line.isEnding)
            if line.isAttached {
                Button(String(localized: "Detach"), systemImage: "rectangle.portrait.and.arrow.right", action: onDetach)
                    .tint(Palette.idle.color)
            }
        }
    }

    private var row: some View {
        let session = line.session
        return SessionRow(
            name: session.name,
            line: line.line,
            isCompanion: line.companionOf != nil,
            // the Attached group's heading says it: the mark would only crowd the row
            isAttached: false,
            isEnding: line.isEnding,
            isDuplicating: line.isDuplicating,
            peer: line.peer?.badge,
            isInert: !line.isAttachable && line.question == nil,
            question: line.question,
            progress: line.progress?.work
        ) {
            if let status = session.status, !status.allSatisfy(\.isWhitespace) {
                AgentStatusBadge(
                    status: status,
                    colorHex: session.statusColor,
                    shape: session.statusShape,
                    blinks: session.statusBlink == true
                )
            }
            if line.isCollapsed {
                CompanionsCount(line.companions)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("session-\(session.name)")
    }

    @ViewBuilder
    private func menuButton(_ item: SessionLine.MenuItem) -> some View {
        switch item {
        case .attach:
            Button(String(localized: "Attach"), systemImage: "link", action: onOpen)

        case .detach:
            Button(String(localized: "Detach"), systemImage: "rectangle.portrait.and.arrow.right", action: onDetach)

        case .duplicate:
            DuplicateButton(action: onDuplicate)
                .disabled(!line.canDuplicate)

        case .chatView:
            ChatViewToggle(choice: chatView)

        case .rename:
            Button(String(localized: "Rename session…"), systemImage: "pencil", action: onRename)
                .disabled(line.isEnding)

        case .end:
            Button(String(localized: "End session"), systemImage: "xmark.circle", role: .destructive, action: onAskEnd)
                .disabled(line.isEnding)
        }
    }
}
