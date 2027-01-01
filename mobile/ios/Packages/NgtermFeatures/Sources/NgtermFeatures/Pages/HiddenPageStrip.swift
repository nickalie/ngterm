import NgtermCore
import NgtermDesign
import SwiftUI

/// A page that the user, or its machine, hid: its name, with **Show** to bring it back as it was.
internal struct HiddenPageStrip: View {
    internal let page: RemotePage
    internal let onShow: @MainActor () -> Void

    internal var body: some View {
        HStack(spacing: Spacing.medium) {
            Text(String(localized: "\(page.name) is hidden"))
                .font(Typography.banner)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(action: onShow) {
                Text(String(localized: "Show"))
                    .font(Typography.banner)
                    .frame(minWidth: Spacing.hitTarget, minHeight: Spacing.hitTarget)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(String(localized: "Show \(page.name)"))
            .accessibilityIdentifier("page-show")
        }
        .padding(.horizontal, Spacing.medium)
        .background(
            Color(uiColor: .secondarySystemBackground),
            in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
        )
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("page-hidden-\(page.name)")
    }
}
