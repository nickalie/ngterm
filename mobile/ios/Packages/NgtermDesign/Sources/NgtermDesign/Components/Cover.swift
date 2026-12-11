import SwiftUI

/// A veil over a pane that can't be used as it is: another device drives it, it is attaching, its program ended.
///
/// Its glyph (a spinner for none), title, what it means, and the action that fixes it. It takes every touch (a tap
/// anywhere on it runs `onTap`, when it has one), and `covered(by:)` hides the pane under it from VoiceOver.
public struct Cover: View {
    private let systemImage: String?
    private let title: String
    private let message: String
    private let action: RowAction?
    private let onTap: RowAction?

    /// The body of the view.
    public var body: some View {
        ZStack {
            Rectangle()
                .fill(.regularMaterial)
                .contentShape(Rectangle())
                .onTapGesture {
                    // the veil takes the touch, so nothing reaches the pane under it
                    onTap?.perform()
                }
                .accessibilityHidden(true)
            VStack(spacing: Spacing.medium) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.largeTitle)
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                        // a tap on its words reaches the veil under them; the action's button takes its own
                        .allowsHitTesting(false)
                } else {
                    ProgressView()
                        .controlSize(.large)
                        .allowsHitTesting(false)
                }
                Group {
                    Text(title)
                        .font(Typography.coverTitle)
                        .accessibilityAddTraits(.isHeader)
                    Text(message)
                        .font(Typography.note)
                        .foregroundStyle(Palette.secondaryText.color)
                }
                .multilineTextAlignment(.center)
                .allowsHitTesting(false)
                .accessibilityActions {
                    // VoiceOver can't reach the hidden veil, so its words offer the veil's tap
                    if let onTap {
                        Button(onTap.title, action: onTap.perform)
                    }
                }
                if let action {
                    Button(action.title, action: action.perform)
                        .prominentAction()
                        .disabled(!action.isEnabled)
                }
            }
            .frame(maxWidth: Spacing.textWidth)
            .padding(Spacing.xLarge)
        }
    }

    /// A cover with `systemImage` (a spinner for `nil`), `title`, `message`, its `action`, and what a tap anywhere on
    /// it does (`onTap`, whose title names it for VoiceOver).
    @preconcurrency
    public init(
        systemImage: String?,
        title: String,
        message: String,
        action: RowAction? = nil,
        onTap: RowAction? = nil
    ) {
        self.systemImage = systemImage
        self.title = title
        self.message = message
        self.action = action
        self.onTap = onTap
    }
}
