import SwiftUI

/// A machine's sessions as a list: the banners (the device is offline, the last refresh failed), the families with a
/// session this app has attached under "Attached", then the top-level sessions (in no workspace) under "Top-level
/// sessions", then the others under "On build-01", companions under their
/// parents, and under the last group a `note` when the machine's app, or its sessions' beside ngterm's, lacks features
/// (agterm).
///
/// Its selection is the session this window shows; selecting another attaches and opens it (`onOpen`), and a row that
/// opens nothing here (a session that ended, a page row) can't be selected. A row's Duplicate session asks
/// `onDuplicate` for a copy of it, its Rename session `onRename` for the sheet, and its companions' control
/// `onCollapse` to hide or show them.
internal struct SessionsList: View {
    internal let machine: String
    internal let attached: [SessionLine]
    internal var topLevel: [SessionLine] = []
    internal let others: [SessionLine]
    internal let banners: SessionsBanners
    internal var note: String?
    internal let selection: String?
    internal let onOpen: @MainActor (String) -> Void
    internal let onDetach: @MainActor (String) -> Void
    internal let onDuplicate: @MainActor (String) -> Void
    internal let chatView: @MainActor (String) -> ChatViewChoice
    internal let onRename: @MainActor (SessionLine) -> Void
    internal let onAskEnd: @MainActor (SessionLine) -> Void
    internal var onCollapse: @MainActor (String, Bool) -> Void = { _, _ in
        // a list without the control: nothing collapses
    }

    internal var body: some View {
        List(selection: selected) {
            if banners.isShown {
                Section {
                    banners
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                }
            }
            group(String(localized: "Attached"), attached, note: topLevel.isEmpty && others.isEmpty ? note : nil)
            group(String(localized: "Top-level sessions"), topLevel, note: others.isEmpty ? note : nil)
            group(String(localized: "On \(machine)"), others, note: note)
        }
        .listStyle(.insetGrouped)
        .accessibilityIdentifier("sessions")
    }

    private var selected: Binding<String?> {
        Binding {
            selection
        } set: { sessionId in
            if let sessionId {
                onOpen(sessionId)
            }
        }
    }

    @ViewBuilder
    private func group(_ title: String, _ lines: [SessionLine], note: String?) -> some View {
        if !lines.isEmpty {
            Section {
                ForEach(lines) { line in
                    SessionEntry(line: line, chatView: chatView(line.id)) {
                        onOpen(line.id)
                    } onDetach: {
                        onDetach(line.id)
                    } onDuplicate: {
                        onDuplicate(line.id)
                    } onRename: {
                        onRename(line)
                    } onAskEnd: {
                        onAskEnd(line)
                    } onCollapse: { collapsed in
                        onCollapse(line.id, collapsed)
                    }
                    .tag(line.id)
                    .selectionDisabled(!line.isAttachable)
                }
            } header: {
                FormHint(title, .header)
            } footer: {
                if let note {
                    FormHint(note, .note)
                        .accessibilityIdentifier("sessions-peer-note")
                }
            }
        }
    }
}
