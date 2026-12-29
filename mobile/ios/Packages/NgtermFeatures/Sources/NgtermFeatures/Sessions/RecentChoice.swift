import NgtermDesign
import SwiftUI

/// How far back a machine's list goes: the choice in words, with the menu of the four spans (mobile/android's
/// `RecentChoice`).
internal struct RecentChoice: View {
    @Binding internal var recent: RecentSpan

    internal var body: some View {
        Menu {
            Picker(String(localized: "Sessions shown"), selection: $recent) {
                ForEach(RecentSpan.choices) { span in
                    Text(span.label).tag(span)
                }
            }
            .pickerStyle(.inline)
            .labelsHidden()
        } label: {
            HStack(spacing: Spacing.xSmall) {
                Text(recent.label)
                Image(systemName: "chevron.up.chevron.down")
                    .imageScale(.small)
                    .accessibilityHidden(true)
            }
            .font(Typography.detail)
            .foregroundStyle(Palette.tint.color)
            .frame(minHeight: Spacing.hitTarget)
            .contentShape(Rectangle())
        }
        .accessibilityLabel(String(localized: "Sessions shown"))
        .accessibilityValue(recent.label)
        .accessibilityIdentifier("sessions-recent")
    }
}
