import NgtermDesign
import SwiftUI

/// Hides a page while what it shows could be seen where the user doesn't look: whenever the app isn't in front (the
/// app switcher's snapshot), and while the screen is recorded, mirrored or shared, which the cover then says.
internal struct SecretCover: ViewModifier {
    @Environment(\.scenePhase)
    private var scenePhase
    @Environment(\.isSceneCaptured)
    private var isCaptured

    internal let identifier: String
    internal let onChange: @MainActor (Bool) -> Void

    private var isCovered: Bool {
        Self.isCovered(phase: scenePhase, captured: isCaptured)
    }

    // a plain ground over the page; a recording or a shared screen is told why it is blank
    private var cover: some View {
        ZStack {
            Color(uiColor: .systemGroupedBackground)
                .ignoresSafeArea()
            if isCaptured {
                VStack(spacing: Spacing.medium) {
                    Image(systemName: "eye.slash")
                        .font(.largeTitle)
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                    Text("Hidden while the screen is recorded or shared")
                        .font(Typography.note)
                        .foregroundStyle(Palette.secondaryText.color)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: Spacing.textWidth)
                .padding(Spacing.xLarge)
            }
        }
        .accessibilityIdentifier(identifier)
    }

    /// Whether the page is hidden in `phase`, `captured` or not.
    internal static func isCovered(phase: ScenePhase, captured: Bool) -> Bool {
        phase != .active || captured
    }

    internal func body(content: Content) -> some View {
        content
            .hiddenFromVoiceOver(when: isCovered)
            .overlay {
                if isCovered {
                    cover
                }
            }
            .onChange(of: isCovered, initial: true) { _, covered in
                onChange(covered)
            }
    }
}
