import NgtermDesign
import SwiftUI

/// How the pairing ended, in words that say what to do next, and the action that does it.
internal struct PairingEndPage: View {
    internal let ending: PairingEnding
    internal let model: PairingModel
    internal let onOpen: @MainActor (String) -> Void
    internal let onClose: @MainActor () -> Void

    internal var body: some View {
        PairingPage {
            VStack(alignment: .leading, spacing: Spacing.large) {
                Image(systemName: ending.isDone ? "checkmark" : StatusTone.failed.shape.symbolName)
                    .font(.title2.weight(.semibold))
                    .foregroundStyle(ending.isDone ? Palette.tint.color : Palette.failed.color)
                    .accessibilityHidden(true)
                Text(ending.title)
                    .font(.title2.bold())
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("pairing-ended")
                Text(ending.body)
            }
            .fixedSize(horizontal: false, vertical: true)
            if let offered = ending.offered {
                ValuePlate(String(localized: "Offered now"), value: offered)
            }
            VStack(spacing: Spacing.small) {
                Button {
                    goOn()
                } label: {
                    Text(wayOn)
                        .frame(maxWidth: .infinity)
                }
                .prominentAction()
                .accessibilityIdentifier("pairing-way-on")
                switch ending.way {
                case .close, .newCode:
                    EmptyView()

                case .open:
                    WideButton(String(localized: "Done"), action: onClose)

                case .retry:
                    WideButton(String(localized: "Use another code")) {
                        model.restart()
                    }
                }
            }
        }
        .onAppear {
            AccessibilityNotification.Announcement(ending.title).post()
        }
    }

    private var wayOn: String {
        switch ending.way {
        case .close:
            String(localized: "Done")

        case .newCode:
            String(localized: "Use another code")

        case .open:
            String(localized: "Show its sessions")

        case .retry:
            String(localized: "Retry")
        }
    }

    private func goOn() {
        switch ending.way {
        case .close:
            onClose()

        case .newCode:
            model.restart()

        case .open(let machineId):
            onOpen(machineId)

        case .retry:
            model.retry()
        }
    }
}
