import NgtermDesign
import SwiftUI

/// The camera's picture while it looks for a pairing code, with what is wrong with the last one it found under it.
///
/// It scans on after a code that isn't ngterm's. After one of agterm it also offers the machine form, as the core's
/// note says to add the machine by its address.
internal struct PairingScanPage<Picture: View>: View {
    internal let model: PairingModel
    internal let refusal: PairingRefusal?
    internal let onManual: @MainActor () -> Void
    @ViewBuilder internal let picture: () -> Picture

    internal var body: some View {
        PairingPage {
            Text("Point the camera at the code on the machine's screen.")
                .fixedSize(horizontal: false, vertical: true)
            Color(uiColor: .secondarySystemGroupedBackground)
                .aspectRatio(1, contentMode: .fit)
                .overlay {
                    picture()
                }
                .clipShape(RoundedRectangle(cornerRadius: Radius.medium, style: .continuous))
                .frame(maxWidth: Spacing.textWidth)
                .frame(maxWidth: .infinity)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(String(localized: "Camera picture"))
                .accessibilityAddTraits(.isImage)
                .accessibilityIdentifier("pairing-picture")
            if let refusal {
                PairingNotACode(refusal: refusal)
            }
            VStack(spacing: Spacing.small) {
                WideButton(String(localized: "Paste the code")) {
                    model.paste()
                }
                .accessibilityIdentifier("pairing-paste")
                if refusal?.note != nil {
                    WideButton(String(localized: "Enter the details by hand"), action: onManual)
                        .accessibilityIdentifier("pairing-by-hand")
                }
                WideButton(String(localized: "Stop scanning")) {
                    model.stopScanning()
                }
                .accessibilityIdentifier("pairing-stop-scan")
            }
        }
    }
}
