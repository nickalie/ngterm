import SwiftUI

/// A session row's control over its companions, at the row's end.
///
/// A chevron points down while they show and forward while they are collapsed, in a 44 pt square. VoiceOver reads
/// what a tap does ("Hide the companions of api", "Show the 3 companions of api") and the state it leaves (Expanded,
/// Collapsed).
public struct CompanionsToggle: View {
    @Environment(\.accessibilityReduceMotion)
    private var reduceMotion

    private let name: String
    private let companions: Int
    private let isCollapsed: Bool
    private let onToggle: @MainActor () -> Void

    /// The body of the view.
    public var body: some View {
        Button {
            withAnimation(Motion.animation(Motion.quick, reduceMotion: reduceMotion)) {
                onToggle()
            }
        } label: {
            Image(systemName: isCollapsed ? "chevron.forward" : "chevron.down")
                .font(Typography.statusWord)
                .rowForeground(Palette.secondaryText.color)
                .frame(width: Spacing.hitTarget, height: Spacing.hitTarget)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(label)
        .accessibilityValue(
            isCollapsed
                ? String(localized: "Collapsed", bundle: .module)
                : String(localized: "Expanded", bundle: .module)
        )
        .accessibilityIdentifier("companions-\(name)")
    }

    private var label: String {
        isCollapsed
            ? String(
                AttributedString(
                    localized: "Show the ^[\(companions) companions](inflect: true) of \(name)",
                    bundle: .module
                ).characters
            )
            : String(localized: "Hide the companions of \(name)", bundle: .module)
    }

    /// The control of the session `name` over its `companions`, collapsed or not; a tap calls `onToggle`.
    @preconcurrency
    public init(name: String, companions: Int, isCollapsed: Bool, onToggle: @escaping @MainActor () -> Void) {
        self.name = name
        self.companions = companions
        self.isCollapsed = isCollapsed
        self.onToggle = onToggle
    }
}
