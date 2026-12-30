import NgtermDesign
import NgtermPlatform
import SwiftUI
import UIKit

/// Where to get a pairing code, the name and the key this device pairs with, and the ways to give the code: scan it,
/// paste it, or enter the machine's details by hand.
///
/// A device with no camera shows no Scan. What went wrong (a text that is no code, a camera that can't be used) shows
/// over the ways.
internal struct PairingCodePage: View {
    /// What shows a pairing code on a machine without the desktop app.
    internal static let command = "ngtermctl phone pair"

    @Environment(\.openURL)
    private var openURL

    internal let model: PairingModel
    internal let refusal: PairingRefusal?
    internal let onManual: @MainActor () -> Void
    @State private var typed: String
    @State private var isAsking = false
    @FocusState private var isNaming: Bool

    internal var body: some View {
        PairingPage {
            Text(
                """
                On the machine, open ngterm's Settings, choose Phones, then Add Phone. Scan the code that it shows.
                """
            )
            .fixedSize(horizontal: false, vertical: true)
            ValuePlate(String(localized: "With no desktop app there, run"), value: Self.command) {
                CopyButton(Self.command)
            }
            nameField
            if model.keys.count > 1 {
                keyChoice
            }
            problems
            ways
        }
    }

    private var nameField: some View {
        VStack(alignment: .leading, spacing: Spacing.small) {
            FormHint(String(localized: "This device's name"), .header)
            // built as the machine form's name is (FormField): it wraps at large text sizes, and the plate's padding is
            // around the field, not in it, or the accessibility audit finds its text clipped
            VStack {
                TextField(String(localized: "This device's name"), text: $typed, axis: .vertical)
                    .font(Typography.plateValue)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                    .submitLabel(.done)
                    .frame(minHeight: Spacing.hitTarget)
                    .focused($isNaming)
                    .accessibilityIdentifier("pairing-name")
            }
            .padding(.horizontal, Spacing.medium)
            .background(
                Color(uiColor: .secondarySystemGroupedBackground),
                in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
            )
            .onChange(of: typed) { _, text in
                // in a field that wraps, Done types a line break
                if text.contains(where: \.isNewline) {
                    isNaming = false
                }
                // the field shows what the machine's list will
                model.rename(text)
                if typed != model.name {
                    typed = model.name
                }
            }
            if model.name.isEmpty {
                InlineProblem(String(localized: "Enter a name for the machine's list."))
            } else {
                FormHint(String(localized: "The machine lists it. No spaces or quotes."), .note)
            }
        }
    }

    private var keyChoice: some View {
        VStack(alignment: .leading, spacing: Spacing.small) {
            FormHint(String(localized: "Key"), .header)
            Menu {
                ForEach(model.keys) { key in
                    // a toggle: the menu draws its checkmark, and VoiceOver reads the picked key as selected
                    Toggle(
                        isOn: Binding {
                            key.id == model.keyId
                        } set: { _ in
                            model.pickKey(key.id)
                        }
                    ) {
                        Text(key.origin)
                        Text(verbatim: key.fingerprint)
                    }
                }
            } label: {
                HStack(spacing: Spacing.small) {
                    if let key = model.keys.first(where: { $0.id == model.keyId }) {
                        KeyChoiceLabel(key: key)
                    }
                    Spacer(minLength: Spacing.small)
                    Image(systemName: "chevron.up.chevron.down")
                        .foregroundStyle(Palette.tint.color)
                        .accessibilityHidden(true)
                }
                .foregroundStyle(.primary)
                .multilineTextAlignment(.leading)
                .padding(.horizontal, Spacing.medium)
                .padding(.vertical, Spacing.small)
                .frame(minHeight: Spacing.hitTarget)
                .background(
                    Color(uiColor: .secondarySystemGroupedBackground),
                    in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
                )
            }
            .accessibilityIdentifier("pairing-key")
        }
    }

    @ViewBuilder private var problems: some View {
        if let refusal {
            PairingNotACode(refusal: refusal)
        }
        switch model.camera {
        case .absent, .off, .scanning:
            EmptyView()

        case .failed:
            InlineProblem(String(localized: "The camera couldn't be opened. Paste the code instead."))

        case .refused:
            VStack(alignment: .leading, spacing: .zero) {
                InlineProblem(
                    String(
                        localized: """
                            ngterm may not use the camera. Allow it in the device's settings, or paste the code.
                            """
                    )
                )
                Button {
                    if let settings = URL(string: UIApplication.openSettingsURLString) {
                        openURL(settings)
                    }
                } label: {
                    Text("Open settings")
                        .frame(minHeight: Spacing.hitTarget)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
                .accessibilityIdentifier("pairing-camera-settings")
            }
        }
    }

    private var ways: some View {
        VStack(spacing: Spacing.small) {
            if model.camera != .absent {
                Button {
                    isAsking = true
                } label: {
                    Label(String(localized: "Scan the code"), systemImage: "qrcode.viewfinder")
                        .frame(maxWidth: .infinity)
                }
                .prominentAction()
                .disabled(!model.isReady || isAsking)
                .accessibilityIdentifier("pairing-scan")
                .task(id: isAsking) {
                    if isAsking {
                        await model.scan()
                        isAsking = false
                    }
                }
            }
            WideButton(String(localized: "Paste the code")) {
                model.paste()
            }
            .disabled(!model.isReady)
            .accessibilityIdentifier("pairing-paste")
            WideButton(String(localized: "Enter the details by hand"), action: onManual)
                .accessibilityIdentifier("pairing-by-hand")
        }
    }

    /// The page over `model`, whose last text started no pairing for `refusal`; `onManual` opens the machine form.
    internal init(model: PairingModel, refusal: PairingRefusal?, onManual: @escaping @MainActor () -> Void) {
        self.model = model
        self.refusal = refusal
        self.onManual = onManual
        _typed = State(initialValue: model.name)
    }
}
