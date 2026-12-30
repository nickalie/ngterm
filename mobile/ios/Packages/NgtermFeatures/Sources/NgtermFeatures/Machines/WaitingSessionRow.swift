import NgtermCore
import NgtermDesign
import SwiftUI

/// A session that waits for the user, above the machines: where it is, its status and the question it holds.
///
/// A tap opens the question, or the session when it holds none (`onOpen`).
internal struct WaitingSessionRow: View {
    internal let waiting: WaitingSession
    internal let onOpen: @MainActor () -> Void

    internal var body: some View {
        let session = waiting.session
        Button(action: onOpen) {
            SessionRow(name: session.name, line: line, question: session.question?.ask.title) {
                if let status = session.status, !status.allSatisfy(\.isWhitespace) {
                    AgentStatusBadge(
                        status: status,
                        colorHex: session.statusColor,
                        shape: session.statusShape,
                        blinks: session.statusBlink == true
                    )
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("waiting-\(session.name)")
    }

    // the machine, its window when it has several, and a companion's parent
    private var line: String {
        [waiting.machineLabel, waiting.windowName, waiting.parentName].compactMap(\.self).joined(separator: " · ")
    }
}
