import NgtermCore
import NgtermDesign
import SwiftUI

/// The bar over a page: Close, the page's name and title, and what the page offers.
///
/// Back and forward show on a page with navigation, the search on a text file or a log, and Hide on a page over a
/// session or a pane. At the accessibility text sizes the name has a line of its own over the buttons.
internal struct PageBar: View {
    /// What the bar's buttons do.
    internal struct Actions {
        internal let close: @MainActor () -> Void
        internal let hide: @MainActor () -> Void
        internal let reload: @MainActor () -> Void
        internal let search: @MainActor () -> Void
        internal let navigate: @MainActor (Bool) -> Void
    }

    @Environment(\.dynamicTypeSize)
    private var typeSize

    internal let page: RemotePage
    internal let actions: Actions

    internal var body: some View {
        Group {
            if typeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: 0) {
                    name
                        .padding(.horizontal, Spacing.medium)
                        .padding(.top, Spacing.small)
                    HStack(spacing: 0) {
                        close
                        Spacer(minLength: 0)
                        buttons
                    }
                }
            } else {
                HStack(spacing: 0) {
                    close
                    name
                    Spacer(minLength: Spacing.small)
                    buttons
                }
            }
        }
        .padding(.horizontal, Spacing.xSmall)
        .background(Color(uiColor: .secondarySystemBackground))
        .overlay(alignment: .bottom) {
            Divider()
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("page-bar")
    }

    private var name: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(page.name)
                .font(Typography.banner)
            if let line {
                Text(line)
                    .font(Typography.note)
                    .foregroundStyle(Palette.secondaryText.color)
            }
        }
        .lineLimit(typeSize.isAccessibilitySize ? Spacing.rowLines : 1)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("page-name")
    }

    // the page's own title, unless it only repeats the name
    private var line: String? {
        guard let title = page.title, title != page.name, !title.allSatisfy(\.isWhitespace) else {
            return nil
        }
        return title
    }

    private var close: some View {
        button(String(localized: "Close page"), "xmark", id: "page-close", action: actions.close)
    }

    @ViewBuilder private var buttons: some View {
        if page.navigation {
            button(String(localized: "Go back in the page"), "chevron.backward", id: "page-back") {
                actions.navigate(false)
            }
            .disabled(!page.canGoBack)
            button(String(localized: "Go forward in the page"), "chevron.forward", id: "page-forward") {
                actions.navigate(true)
            }
            .disabled(!page.canGoForward)
        }
        if page.searchable {
            button(String(localized: "Find in page"), "magnifyingglass", id: "page-search", action: actions.search)
        }
        button(String(localized: "Reload page"), "arrow.clockwise", id: "page-reload", action: actions.reload)
        if !page.isSession {
            button(String(localized: "Hide page"), "eye.slash", id: "page-hide", action: actions.hide)
        }
    }

    private func button(
        _ label: String,
        _ systemImage: String,
        id: String,
        action: @escaping @MainActor () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .imageScale(.medium)
                .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                .frame(minWidth: Spacing.hitTarget, minHeight: Spacing.hitTarget)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(label)
        .accessibilityIdentifier(id)
    }
}
