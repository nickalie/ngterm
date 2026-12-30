import NgtermDesign
import NgtermPlatform
import SwiftUI

/// Add machine by a pairing code (mobile/android's `PairingScreen`): where to get a code and the ways to give it, the
/// camera while it scans, the pairing with the questions of its login and the digits to compare, or how it ended.
///
/// It closes only by its button while a pairing is under way, which that cancels. The screen stays on while the digits
/// show. The camera's picture and the pages of a pairing under way are hidden while the app isn't in front or the
/// screen is recorded or shared.
internal struct PairingView: View {
    internal let model: PairingModel
    internal let onManual: @MainActor () -> Void
    internal let onOpen: @MainActor (String) -> Void
    internal let onClose: @MainActor () -> Void

    internal var body: some View {
        NavigationStack {
            page
                .navigationTitle(String(localized: "Add machine"))
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(String(localized: "Close"), action: onClose)
                            .accessibilityIdentifier("pairing-close")
                    }
                }
        }
        .interactiveDismissDisabled(model.isPairing)
        .onChange(of: model.showsDigits, initial: true) { _, showsDigits in
            model.keepScreenOn(showsDigits)
        }
        .onDisappear {
            model.close()
        }
    }

    @ViewBuilder private var page: some View {
        switch model.stage {
        case .code(let isRefused) where model.camera == .scanning:
            PairingScanPage(model: model, isRefused: isRefused) {
                CodeScanner { text in
                    model.take(text)
                } onFailure: {
                    model.cameraFailed()
                }
            }
            .modifier(cover)

        case .code(let isRefused):
            PairingCodePage(model: model, isRefused: isRefused, onManual: onManual)

        case .running(_, _, .some(.hostKey(let machine, let fingerprint))):
            HostKeyPage(machine: machine, fingerprint: fingerprint, isListed: true) { trust in
                model.answerHostKey(fingerprint, trust: trust)
            }
            .modifier(cover)

        case .running(_, _, .some(.signIn(let machine, let message, let url))):
            SignInPage(machine: machine, message: message, url: url) {
                model.restart()
            }
            .id(url)
            .modifier(cover)

        case .running(let offer, let step, nil):
            PairingProgressPage(offer: offer, step: step) {
                model.restart()
            }
            .modifier(cover)

        case .ended(let offer, let outcome):
            PairingEndPage(
                ending: PairingEnding(outcome, host: offer.host),
                model: model,
                onOpen: onOpen,
                onClose: onClose
            )
        }
    }

    private var cover: SecretCover {
        SecretCover(identifier: "pairing-cover") { _ in
            // the page keeps nothing that a cover has to clear
        }
    }
}
